// SPDX-License-Identifier: MPL-2.0
// OS-ASK-QUEUE-5: the OS's own window for a request an app (or agent) posted: the OS names the asker, the asker names the title and
// the inputs. It draws four abstract kinds (text, choose, approve, hidden); an app's `custom:` kind is drawn as its fallback kind.
// A hidden value is typed here, offered "use once" or "save", and goes to the OS; the window never shows it back. Requests behind
// this one wait ("n more waiting"). Closing the window is "Decline".
import { KeyRound } from "lucide-react";
import { useState } from "react";
import { Button, Input, Textarea } from "../kit";
import { PromptWindow } from "./PromptWindow";
import { vaultCode } from "./keystore";
import { UnlockBody, useVaultForm } from "./KeystoreSheet";
import type { Keystore } from "./useKeystore";
import type { AskAnswer, AskField, AskRequest } from "./os";

/** The kind the window draws for `f`. */
export function drawnKind(f: AskField): string {
  if (!f.kind.startsWith("custom:")) return f.kind;
  return ["text", "choose", "approve", "hidden"].includes(f.fallback) ? f.fallback : "text";
}

/** What the person may do with a hidden value: what the asker allows. */
export function keepChoices(f: AskField): ("once" | "save")[] {
  return f.keep === "once" ? ["once"] : f.keep === "save" ? ["save"] : ["once", "save"];
}

type Draft = Record<string, string | string[]>;

/** The keep choice a hidden value starts with: the one the asker allows, else "use once" (never stores; the person may switch to save). */
export function defaultKeep(f: AskField): "once" | "save" {
  return keepChoices(f)[0]!;
}

/** True when every required field has an answer (a hidden one also needs its keep choice). */
export function ready(req: AskRequest, draft: Draft, keep: Record<string, "once" | "save">): boolean {
  return req.fields.every((f) => {
    if (drawnKind(f) === "hidden" && !keep[f.name] && (draft[f.name] ?? "") !== "") return false;
    if (!f.required) return true;
    const v = draft[f.name];
    return Array.isArray(v) ? v.length > 0 : (v ?? "") !== "";
  });
}

/** An answer that saves a hidden value needs the keystore open (the host refuses it when locked). */
export function needsKeystore(req: AskRequest, keep: Record<string, "once" | "save">): boolean {
  return req.fields.some((f) => drawnKind(f) === "hidden" && keep[f.name] === "save");
}

/** The keystore is locked and this answer saves into it: unlock here (passphrase + the stay-open box) and answer in place. */
function AskUnlock({ ks, why }: { ks: Keystore; why: string }) {
  const f = useVaultForm("unlock", ks);
  return (
    <div className="flex flex-col gap-2 rounded-lg border p-3" data-ask-unlock>
      <UnlockBody f={f} why={null} line={why} />
      <div className="flex justify-end">
        <Button type="submit" form="keystore-form" disabled={!f.ready || f.busy} data-ask-unlock-submit>
          {f.busy ? "Unlocking…" : "Unlock"}
        </Button>
      </div>
    </div>
  );
}

export function AskWindow({ req, waiting, reply, ks }: { req: AskRequest; waiting: number; reply: (id: string, a: AskAnswer) => Promise<void>; ks?: Keystore }) {
  const [draft, setDraft] = useState<Draft>({});
  const [keep, setKeep] = useState<Record<string, "once" | "save">>(() =>
    Object.fromEntries(req.fields.filter((f) => drawnKind(f) === "hidden").map((f) => [f.name, defaultKeep(f)])),
  );
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const send = (answer: AskAnswer) => {
    setBusy(true);
    setError(null);
    reply(req.id, answer)
      .catch((e) => setError(String(e instanceof Error ? e.message : e)))
      .finally(() => setBusy(false));
  };
  // Locked keystore: shown as soon as a "save" is chosen and the keystore is known to be locked, or when the host refused with `locked`.
  const lockedErr = error !== null && vaultCode(error) === "locked";
  const showUnlock = !!ks?.available && ks.status?.exists === true && ks.status?.unlocked !== true && (lockedErr || needsKeystore(req, keep));
  const set = (name: string, v: string | string[]) => setDraft((d) => ({ ...d, [name]: v }));
  const toggle = (f: AskField, label: string) => {
    const cur = (draft[f.name] as string[] | undefined) ?? [];
    set(f.name, cur.includes(label) ? cur.filter((x) => x !== label) : [...cur, label]);
  };
  return (
    <PromptWindow
      id={req.id}
      title={req.title}
      description={`${req.poster.name} asks you${waiting > 0 ? ` · ${waiting} more waiting` : ""}`}
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={() => send({ decline: true, values: {}, keep: {} })} data-ask-decline>
            Decline
          </Button>
          <Button disabled={busy || !ready(req, draft, keep)} onClick={() => send({ values: draft, keep })} data-ask-send>
            Send
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 text-sm" data-ask-request={req.id}>
        {req.body && <p className="whitespace-pre-wrap text-muted-foreground">{req.body}</p>}
        {req.fields.map((f) => {
          const kind = drawnKind(f);
          return (
            <div key={f.name} className="flex flex-col gap-1.5" data-ask-field={f.name}>
              <label className="font-medium">{f.label}{!f.required && <span className="text-muted-foreground"> (optional)</span>}</label>
              {f.help && <span className="text-muted-foreground">{f.help}</span>}
              {kind === "text" && (f.multiline ? <Textarea value={(draft[f.name] as string) ?? ""} onChange={(e) => set(f.name, e.target.value)} /> : <Input value={(draft[f.name] as string) ?? ""} onChange={(e) => set(f.name, e.target.value)} />)}
              {(kind === "choose" || kind === "approve") && (
                <div className="flex flex-wrap gap-2">
                  {f.options.map((o) => {
                    const on = f.multi && kind === "choose" ? ((draft[f.name] as string[] | undefined) ?? []).includes(o.label) : draft[f.name] === o.label;
                    return (
                      <Button key={o.label} variant={on ? "default" : "outline"} title={o.description || undefined} onClick={() => (f.multi && kind === "choose" ? toggle(f, o.label) : set(f.name, o.label))}>
                        {o.label}
                      </Button>
                    );
                  })}
                </div>
              )}
              {kind === "hidden" && (
                <>
                  <div className="flex items-center gap-2">
                    <KeyRound className="size-4 shrink-0" />
                    <Input type="password" autoComplete="off" spellCheck={false} value={(draft[f.name] as string) ?? ""} onChange={(e) => set(f.name, e.target.value)} data-ask-hidden />
                  </div>
                  <div className="flex gap-2">
                    {keepChoices(f).map((k) => (
                      <Button key={k} variant={keep[f.name] === k ? "default" : "outline"} onClick={() => setKeep((m) => ({ ...m, [f.name]: k }))} data-ask-keep={k}>
                        {k === "once" ? "Use once, do not store" : "Save to the keystore"}
                      </Button>
                    ))}
                  </div>
                </>
              )}
            </div>
          );
        })}
        {showUnlock && <AskUnlock ks={ks!} why={"Saving this value needs the keystore. Unlock it here, or choose Use once instead."} />}
        {error && !(lockedErr && (showUnlock || ks?.status?.unlocked === true)) && <p role="alert" className="text-destructive">{error}</p>}
      </div>
    </PromptWindow>
  );
}
