// SPDX-License-Identifier: Apache-2.0
// "Add server" (CLOUD-MANAGER.md 8.1 Targets list, 5.3 install, 4.2 pairing), in the one modal (AppDialog):
//   1. where: host, port, user (port 22 and root filled in; the list name is optional, under Advanced);
//   2. the first connect: the server's host key, to compare before anything is trusted (TOFU);
//   3. the check, then either install the manager with this device pinned as its first admin (no code), or, when a manager
//      already runs there, pair with the one-time code from its log;
//   4. done: the server, and the admin the manager pinned (this device's key fingerprint).
// The flow's state lives in the store (`m.addServer`); this view only reads it and calls `a.addServer.*`.
import { Check, ChevronRight, Copy, KeyRound, ShieldCheck, TriangleAlert, X } from "lucide-react";
import { useId, useState, type ReactNode } from "react";
import { AppDialog, Button, cn, Field, Input, ProgressLine, RefusalBanner } from "../../vendor/kit";
import { addressProblem, installBlocker, megabytes, PAIR_CODE, type AddServerStep, type Model } from "../store";
import type { ServerCheck } from "../types";
import type { Actions } from "../useServices";

const STEPS: { id: AddServerStep; label: string }[] = [
  { id: "address", label: "Where" },
  { id: "hostkey", label: "Host key" },
  { id: "check", label: "Pair" },
  { id: "done", label: "Done" },
];

function Stepper({ step }: { step: AddServerStep }) {
  const at = STEPS.findIndex((s) => s.id === step);
  return (
    <ol className="flex items-center gap-1 text-[11px] text-muted-foreground" aria-label="Steps">
      {STEPS.map((s, i) => (
        <li key={s.id} className="flex items-center gap-1" aria-current={i === at ? "step" : undefined}>
          <span className={cn("grid size-5 place-items-center rounded-full border font-mono text-[10px]", i < at && "border-ok/50 bg-ok/10 text-ok", i === at && "border-primary bg-primary/10 text-foreground")}>{i < at ? <Check className="size-3" /> : i + 1}</span>
          <span className={cn(i === at && "font-medium text-foreground")}>{s.label}</span>
          {i < STEPS.length - 1 && <ChevronRight className="size-3 opacity-50" />}
        </li>
      ))}
    </ol>
  );
}

export function CopyLine({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="flex items-center gap-2 rounded-md border bg-raised/40 px-2 py-1.5">
      <code className="min-w-0 flex-1 truncate font-mono text-[11px]" title={text}>
        {text}
      </code>
      <Button
        size="icon-xs"
        variant="ghost"
        aria-label={copied ? "Copied" : `Copy ${label}`}
        onClick={() => void navigator.clipboard?.writeText(text).then(() => (setCopied(true), setTimeout(() => setCopied(false), 1500)))}
      >
        {copied ? <Check /> : <Copy />}
      </Button>
    </div>
  );
}

function CheckRow({ ok, label, value }: { ok: boolean; label: string; value: ReactNode }) {
  return (
    <li className="flex items-center gap-2 py-1 text-sm">
      <span className={cn("grid size-5 place-items-center rounded-full [&_svg]:size-3", ok ? "bg-ok/15 text-ok" : "bg-danger/15 text-danger")}>{ok ? <Check /> : <X />}</span>
      <span className="w-40 shrink-0 text-muted-foreground">{label}</span>
      <span className="min-w-0 truncate">{value}</span>
    </li>
  );
}

function CheckList({ c }: { c: ServerCheck }) {
  return (
    <ul aria-label="Server check" className="rounded-lg border bg-card px-3 py-1.5">
      <CheckRow ok label="System" value={`${c.os} · ${c.arch}`} />
      <CheckRow ok={c.memoryMb >= 512} label="Memory" value={megabytes(c.memoryMb)} />
      <CheckRow ok={c.diskFreeGb >= 2} label="Free disk" value={`${c.diskFreeGb} GB`} />
      <CheckRow ok={Boolean(c.docker)} label="Docker" value={c.docker ? `Docker Engine ${c.docker}` : "Not installed"} />
      <CheckRow ok={c.dockerAccess} label="User may use Docker" value={c.dockerAccess ? "Yes" : "No (not in the docker group)"} />
      <CheckRow ok={c.forwarding} label="SSH forwarding" value={c.forwarding ? "Works" : "Off (AllowTcpForwarding)"} />
    </ul>
  );
}

export function AddServerDialog({ m, a }: { m: Model; a: Actions }) {
  const w = m.addServer;
  const id = useId();
  const s = a.addServer;
  if (!w) return null;
  const problem = addressProblem(w.address);
  const blocker = w.check ? installBlocker(w.check) : null;
  const where = `${w.address.user}@${w.address.host}${w.address.port === 22 ? "" : `:${w.address.port}`}`;

  let body: ReactNode = null;
  let footer: ReactNode = null;
  switch (w.step) {
    case "address":
      body = (
        <form
          id={`${id}-form`}
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (!problem) s.connect();
          }}
        >
          <div className="grid gap-3 sm:grid-cols-[1fr_6rem]">
            <Field id={`${id}-host`} label="Server">
              <Input id={`${id}-host`} autoFocus autoComplete="off" spellCheck={false} placeholder="home.example.net or 203.0.113.7" value={w.address.host} onChange={(e) => s.edit({ address: { host: e.target.value } })} />
            </Field>
            <Field id={`${id}-port`} label="Port">
              <Input id={`${id}-port`} inputMode="numeric" value={String(w.address.port || "")} onChange={(e) => s.edit({ address: { port: Number(e.target.value.replace(/\D/g, "").slice(0, 5)) } })} />
            </Field>
          </div>
          <Field id={`${id}-user`} label="User" hint="BattalionOS logs in as this user with this device's own SSH key. The user must be able to use Docker.">
            <Input id={`${id}-user`} autoComplete="off" spellCheck={false} value={w.address.user} onChange={(e) => s.edit({ address: { user: e.target.value } })} />
          </Field>
          <details className="group rounded-lg border px-3 py-2 text-sm">
            <summary className="cursor-pointer text-xs text-muted-foreground select-none">Advanced</summary>
            <div className="pt-3">
              <Field id={`${id}-name`} label="Name in the list" hint="Left empty, the server is named after its address.">
                <Input id={`${id}-name`} autoComplete="off" placeholder={w.address.host.split(".")[0] || "home-server"} value={w.name} onChange={(e) => s.edit({ name: e.target.value })} />
              </Field>
            </div>
          </details>
          <p className="text-xs text-muted-foreground">Everything goes through SSH. Nothing opens a new port on the server.</p>
        </form>
      );
      footer = (
        <>
          <Button variant="ghost" onClick={s.close} disabled={w.busy}>
            Cancel
          </Button>
          <Button type="submit" form={`${id}-form`} disabled={Boolean(problem) || w.busy}>
            {w.busy ? "Connecting…" : "Connect"}
          </Button>
        </>
      );
      break;
    case "hostkey":
      body = w.probe && (
        <div className="flex flex-col gap-4">
          <p className="text-sm">
            First connection to <span className="font-mono">{where}</span>. Compare the server's host key with the one the server itself shows before you trust it.
          </p>
          <div className="flex flex-col gap-1 rounded-lg border border-warn/50 bg-warn/5 p-3">
            <span className="flex items-center gap-1.5 text-xs font-medium text-warn">
              <KeyRound className="size-3.5" /> {w.probe.hostKey.alg} host key
            </span>
            <code className="font-mono text-sm break-all" aria-label="Host key fingerprint">
              {w.probe.hostKey.fingerprint}
            </code>
          </div>
          <div className="flex flex-col gap-1.5 text-xs text-muted-foreground">
            <span>On the server, this prints its fingerprint:</span>
            <CopyLine text="ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub" label="the command" />
          </div>
          <div className="flex flex-col gap-1.5 text-xs text-muted-foreground">
            <span>
              This device's SSH key. If the login is refused, add it to <span className="font-mono">~{w.address.user}/.ssh/authorized_keys</span>:
            </span>
            <CopyLine text={w.probe.deviceSshKey} label="this device's SSH key" />
          </div>
        </div>
      );
      footer = (
        <>
          <Button variant="ghost" onClick={s.back} disabled={w.busy}>
            Back
          </Button>
          <Button onClick={s.trust} disabled={w.busy}>
            {w.busy ? "Checking the server…" : "It matches: trust it"}
          </Button>
        </>
      );
      break;
    case "check":
      body = w.check && (
        <div className="flex flex-col gap-4">
          <CheckList c={w.check} />
          {w.check.manager === "none" ? (
            <section aria-label="Install the manager" className="flex flex-col gap-2">
              <h3 className="text-xs font-medium tracking-wide text-muted-foreground uppercase">Install the manager</h3>
              <p className="text-sm">
                BattalionOS starts the cloud manager on {w.address.host}, listening on 127.0.0.1 only, and pins this device as its first admin. No code to type.
              </p>
              <div className="flex items-center gap-2 rounded-lg border bg-card px-3 py-2 text-xs">
                <ShieldCheck className="size-4 shrink-0 text-ok" />
                <span className="min-w-0">
                  <span className="block font-medium">Admin: This PC</span>
                  <span className="block truncate text-muted-foreground">its services key is passed as --admin-key; the key is public, so that is safe</span>
                </span>
              </div>
              {blocker && (
                <div role="alert" className="flex gap-2 rounded-lg border border-danger/60 bg-danger/10 p-3 text-sm text-danger">
                  <TriangleAlert className="size-4 shrink-0" />
                  <span>{blocker}</span>
                </div>
              )}
            </section>
          ) : (
            <section aria-label="Pair with the code" className="flex flex-col gap-2">
              <h3 className="text-xs font-medium tracking-wide text-muted-foreground uppercase">Pair with its code</h3>
              <p className="text-sm">A manager already runs there and waits for its pairing code. It printed the code once to its log:</p>
              <CopyLine text="docker logs battalion-cloud-manager" label="the command" />
              <Field id={`${id}-code`} label="Pairing code" hint="16 letters and digits. It works once, for 10 minutes.">
                <Input
                  id={`${id}-code`}
                  autoFocus
                  autoComplete="one-time-code"
                  spellCheck={false}
                  className="max-w-64 font-mono tracking-wider uppercase"
                  placeholder="XXXX-XXXX-XXXX-XXXX"
                  value={w.code}
                  onChange={(e) => s.edit({ code: e.target.value })}
                  onKeyDown={(e) => e.key === "Enter" && PAIR_CODE.test(w.code) && s.pair()}
                />
              </Field>
            </section>
          )}
          {w.busy && <ProgressLine value={null} />}
        </div>
      );
      footer = (
        <>
          <Button variant="ghost" onClick={s.back} disabled={w.busy}>
            Back
          </Button>
          {w.check?.manager === "none" ? (
            blocker ? (
              <Button variant="outline" onClick={s.trust} disabled={w.busy}>
                Check again
              </Button>
            ) : (
              <Button onClick={s.install} disabled={w.busy}>
                {w.busy ? "Installing the manager…" : "Install and pair"}
              </Button>
            )
          ) : (
            <Button onClick={s.pair} disabled={w.busy || !PAIR_CODE.test(w.code)}>
              {w.busy ? "Pairing…" : "Pair"}
            </Button>
          )}
        </>
      );
      break;
    case "done":
      body = w.added && (
        <div className="flex flex-col gap-4">
          <div className="flex items-center gap-3 rounded-lg border border-ok/40 bg-ok/10 p-3">
            <ShieldCheck className="size-5 shrink-0 text-ok" />
            <div className="min-w-0 text-sm">
              <div className="font-medium">{w.added.target.label} is paired</div>
              <div className="truncate text-xs text-muted-foreground">
                {w.added.target.server ? `${w.added.target.server.user}@${w.added.target.server.host}` : where} · {w.added.via === "install" ? "admin pinned at install" : "paired with its one-time code"}
              </div>
            </div>
          </div>
          <dl className="grid grid-cols-[8rem_1fr] gap-x-3 gap-y-2 text-sm">
            <dt className="text-muted-foreground">Pinned admin</dt>
            <dd>{w.added.admin.name}</dd>
            <dt className="text-muted-foreground">Its fingerprint</dt>
            <dd className="font-mono text-xs break-all" aria-label="Pinned admin fingerprint">
              {w.added.admin.fingerprint}
            </dd>
            <dt className="text-muted-foreground">Device set</dt>
            <dd>version {w.added.setVersion}, one admin</dd>
            {w.added.target.server && (
              <>
                <dt className="text-muted-foreground">Host key</dt>
                <dd className="font-mono text-xs break-all">{w.added.target.server.hostKeyFingerprint}</dd>
              </>
            )}
          </dl>
          <p className="text-xs text-muted-foreground">Only signed commands from devices in its set are accepted. Add your phone or another PC from the server's Devices tab.</p>
        </div>
      );
      footer = <Button onClick={s.finish}>Open {w.added?.target.label ?? "server"}</Button>;
      break;
  }

  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && !w.busy && (w.step === "done" ? s.finish() : s.close())}
      title="Add server"
      description={w.step === "address" ? "A server you own, reached over SSH with this device's key." : where}
      footer={<div className="flex w-full flex-wrap items-center justify-end gap-2">{footer}</div>}
    >
      <div className="flex flex-col gap-4">
        <Stepper step={w.step} />
        {w.error && <RefusalBanner text={w.error} onDismiss={() => s.edit({})} />}
        {body}
      </div>
    </AppDialog>
  );
}
