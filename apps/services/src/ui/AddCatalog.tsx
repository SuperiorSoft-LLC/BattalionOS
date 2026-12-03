// SPDX-License-Identifier: Apache-2.0
// "Add catalog" (CLOUD-MANAGER.md 7.5): a catalog is a signed file, from a web address or from a file on this PC.
//   1. where: an https address, or "Choose a file…" (the OS picker);
//   2. the engine reads it (`os_services_catalog_probe`, saves nothing) and says who signed it:
//        trusted    the signer is already trusted: show who, and add;
//        untrusted  a signer this PC has not trusted: show the fingerprint to compare, then "Trust and add";
//        unsigned   a local file only, with a warning and a tick box (an unsigned web catalog is refused);
//        refused    changed after it was signed, not a catalog, or not reachable: nothing can be added.
// The engine checks again on `os_services_catalog_add`; this dialog only shows what it said and what the person decided.
import { ShieldAlert, ShieldCheck, TriangleAlert } from "lucide-react";
import { useId, useState, type ReactNode } from "react";
import { errText, type ServicesApi } from "../api";
import { AppDialog, Button, Field, Input, RefusalBanner } from "../../vendor/kit";
import { refusalText, type Model } from "../store";
import type { CatalogProbe } from "../types";
import type { Actions } from "../useServices";
import { CopyLine } from "./AddServer";

/** A web address the engine accepts as a catalog source. */
export const isCatalogUrl = (s: string): boolean => /^https:\/\/[^\s/]+\S*$/i.test(s.trim());

export function AddCatalogDialog({ m, a, api }: { m: Model; a: Actions; api: ServicesApi }) {
  const id = useId();
  const [url, setUrl] = useState("");
  const [probe, setProbe] = useState<CatalogProbe | null>(null);
  const [ack, setAck] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!m.addCatalog) return null;

  const reset = () => {
    setUrl("");
    setProbe(null);
    setAck(false);
    setError(null);
  };
  const close = () => {
    if (busy) return;
    reset();
    a.addCatalog.close();
  };
  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (e) {
      setError(refusalText(errText(e)));
    } finally {
      setBusy(false);
    }
  };
  const check = (source: string) =>
    run(async () => {
      setProbe(null);
      setAck(false);
      setProbe(await api.catalogProbe(source));
    });
  const chooseFile = () =>
    run(async () => {
      const file = await api.pickCatalogFile();
      if (!file) return;
      setUrl(file);
      setProbe(await api.catalogProbe(file));
    });
  const add = (allowUnsigned = false) =>
    run(async () => {
      if (!probe) return;
      await api.catalogAdd(probe.url, allowUnsigned);
      reset();
      a.addCatalog.added(probe.url);
    });
  const trustAndAdd = () =>
    run(async () => {
      if (probe?.state !== "untrusted" || !probe.publicKey) return;
      await api.catalogTrust({ keyId: probe.keyId, publicKey: probe.publicKey, label: probe.name ?? `Key ${probe.keyId}` });
      await api.catalogAdd(probe.url);
      reset();
      a.addCatalog.added(probe.url);
    });

  let result: ReactNode = null;
  let primary: ReactNode = null;
  if (probe?.state === "trusted") {
    result = (
      <div className="flex flex-col gap-2 rounded-lg border border-ok/40 bg-ok/5 p-3 text-sm" aria-label="Signer">
        <div className="flex items-center gap-2 font-medium">
          <ShieldCheck className="size-4 text-ok" /> Signed by {probe.signer.label}
        </div>
        <p className="text-xs text-muted-foreground">
          {probe.services} {probe.services === 1 ? "service" : "services"}
          {probe.skipped > 0 ? `, ${probe.skipped} skipped` : ""}. Key {probe.signer.keyId}, already trusted.
        </p>
        <CopyLine text={probe.signer.fingerprint} label="fingerprint" />
      </div>
    );
    primary = <Button onClick={() => void add()} disabled={busy}>Add catalog</Button>;
  } else if (probe?.state === "untrusted") {
    result = (
      <div className="flex flex-col gap-2 rounded-lg border border-warn/50 bg-warn/5 p-3 text-sm" aria-label="Trust prompt">
        <div className="flex items-center gap-2 font-medium">
          <ShieldAlert className="size-4 text-warn" /> {probe.publicKey ? `Signed by ${probe.name ?? "a publisher"}, whom you have not trusted` : "Signed by a key that cannot be checked"}
        </div>
        {probe.publicKey && probe.fingerprint ? (
          <>
            <p className="text-xs text-muted-foreground">Compare this fingerprint with the one the publisher shows on its own site. Trust it only if they match. Key {probe.keyId}.</p>
            <CopyLine text={probe.fingerprint} label="fingerprint" />
          </>
        ) : (
          <p className="text-xs text-muted-foreground">The catalog is signed with key {probe.keyId}, but it does not carry that key, so nothing proves who signed it. It cannot be added.</p>
        )}
      </div>
    );
    primary = probe.publicKey ? (
      <Button onClick={() => void trustAndAdd()} disabled={busy}>Trust this signer and add</Button>
    ) : null;
  } else if (probe?.state === "unsigned") {
    result = (
      <div className="flex flex-col gap-2 rounded-lg border border-danger/40 bg-danger/5 p-3 text-sm" aria-label="Unsigned catalog">
        <div className="flex items-center gap-2 font-medium">
          <TriangleAlert className="size-4 text-danger" /> This catalog is not signed
        </div>
        <p className="text-xs">{probe.warning}</p>
        {probe.fromFile ? (
          <label className="flex items-center gap-2 text-xs">
            <input type="checkbox" checked={ack} onChange={(e) => setAck(e.target.checked)} /> I made this file, or I trust where it came from.
          </label>
        ) : (
          <p className="text-xs text-muted-foreground">A web catalog must be signed.</p>
        )}
      </div>
    );
    primary = probe.fromFile ? (
      <Button variant="destructive" onClick={() => void add(true)} disabled={busy || !ack}>Add unsigned</Button>
    ) : null;
  } else if (probe?.state === "refused") {
    result = <RefusalBanner text={refusalText(probe.error)} onDismiss={() => setProbe(null)} />;
  }

  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && close()}
      title="Add catalog"
      description="A catalog lists services you can install. It must be signed by a publisher you trust."
      footer={
        <div className="flex w-full flex-wrap items-center justify-end gap-2">
          <Button variant="ghost" onClick={close} disabled={busy}>Cancel</Button>
          {primary}
        </div>
      }
    >
      <div className="flex flex-col gap-4">
        {error && <RefusalBanner text={error} onDismiss={() => setError(null)} />}
        <form
          id={`${id}-form`}
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (isCatalogUrl(url)) void check(url.trim());
          }}
        >
          <Field id={`${id}-url`} label="Web address" hint="An https address of a catalog.json. Its signature is read from the same address plus .minisig.">
            <Input id={`${id}-url`} autoFocus autoComplete="off" spellCheck={false} placeholder="https://example.com/catalog.json" value={url} onChange={(e) => { setUrl(e.target.value); setProbe(null); }} />
          </Field>
          <div className="flex items-center gap-2">
            <Button type="submit" size="sm" disabled={busy || !isCatalogUrl(url)}>{busy ? "Reading…" : "Check"}</Button>
            <span className="text-xs text-muted-foreground">or</span>
            <Button type="button" size="sm" variant="outline" onClick={() => void chooseFile()} disabled={busy}>Choose a file…</Button>
          </div>
        </form>
        {result}
      </div>
    </AppDialog>
  );
}
