// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-1 (docs/server-install.md, "From your desktop"): the "Add a server" sheet of Settings > Paired computers: the address and
// how to sign in, the server's identity to confirm, the steps while the desktop sets it up, and the paired server at the end. The job
// runs in the desktop: closing Settings does not stop it, and the sheet shows it again. Also "Save the kit" for copying it by hand.
import { useCallback, useEffect, useState } from "react";
import { Check, Circle, CircleDashed, CircleX } from "lucide-react";
import { Button, Field, Input, ProgressLine, ToggleGroup, ToggleGroupItem } from "../kit";
import { errorText } from "./peers";
import { addressFields, allowKeyCommand, EMPTY_FORM, formProblem, kitText, startFields, stepsOf, type ServerForm, type ServerJob, type ServerKey, type ServerSetupCall, type ServerSetupState, type SignIn } from "./serverAdd";

/** The chosen one is seen at once (as in PhoneSettings). */
const CHOSEN = "data-[state=on]:bg-primary data-[state=on]:text-primary-foreground";

/** How often a running job is read (the desktop's memory). */
const JOB_MS = 1000;

const plain = (e: unknown) => errorText(e).replace(/\s*\[[a-z_-]+\]\s*$/, "");

export function AddServer({ call, onPaired, onClose, initial }: {
  call: ServerSetupCall;
  /** The server is in the list of paired computers now. */
  onPaired: (id: string) => void;
  onClose: () => void;
  /** Tests: the first paint. */
  initial?: { state: ServerSetupState; form?: ServerForm; key?: ServerKey; error?: string };
}) {
  const [state, setState] = useState<ServerSetupState | null>(initial?.state ?? null);
  const [form, setForm] = useState<ServerForm>(initial?.form ?? EMPTY_FORM);
  const [key, setKey] = useState<ServerKey | null>(initial?.key ?? null);
  const [again, setAgain] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(initial?.error ?? null);
  const read = useCallback(
    (check: boolean) =>
      call("state", { check }).then(
        (s) => setState((old) => (check ? (s as ServerSetupState) : { ...(s as ServerSetupState), kit: old?.kit ?? null, note: old?.note ?? null })),
        (e) => setError(plain(e)),
      ),
    [call],
  );
  useEffect(() => {
    if (!initial) void read(false).then(() => read(true));
  }, [initial, read]);
  const job = state?.job ?? null;
  const running = !!job?.running;
  useEffect(() => {
    if (!running) return;
    const t = setInterval(() => void read(false), JOB_MS);
    return () => clearInterval(t);
  }, [running, read]);
  const peer = job?.peer?.id;
  useEffect(() => {
    if (peer) onPaired(peer);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- once per paired server
  }, [peer]);
  const act = (p: Promise<unknown>) => {
    setBusy(true);
    setError(null);
    return p.then(() => read(false), (e) => setError(plain(e))).finally(() => setBusy(false));
  };
  const set = (patch: Partial<ServerForm>) => (setForm((f) => ({ ...f, ...patch })), setKey(null), setError(null));
  const start = () => {
    if (!key) return;
    const fields = startFields(form, key);
    // The password is kept nowhere on this page once it is handed over.
    setForm((f) => ({ ...f, password: "" }));
    setKey(null);
    void act(call("start", fields).then(() => setAgain(false)));
  };
  const box = "flex flex-col gap-3 rounded-lg border bg-card p-3";
  if (!state) return <div className={box}><p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p></div>;
  if (job && (running || !again)) {
    return (
      <div className={box} role="dialog" aria-label="Add a server" data-server-add="job">
        <JobView job={job} />
        {error && <p className="text-sm text-danger" role="alert">{error}</p>}
        <div className="flex flex-wrap gap-2">
          {running && job.canCancel && <Button size="sm" variant="outline" onClick={() => void act(call("cancel"))} data-server-cancel>Cancel</Button>}
          {job.canPair && !running && <Button size="sm" disabled={busy} onClick={() => void act(call("pair"))} data-server-pair>Pair again</Button>}
          {job.error?.code === "host-key-changed" && <ForgetKey host={job.host} disabled={busy} onForget={() => void act(call("forget", { address: job.host, port: job.port }).then(() => setAgain(true)))} />}
          {!running && <Button size="sm" variant={job.error ? "default" : "outline"} onClick={() => (setForm((f) => ({ ...f, address: f.address || job.host, domain: f.domain || job.domain })), setAgain(true))} data-server-again>{job.error ? "Back" : "Add another server"}</Button>}
          <Button size="sm" variant="outline" onClick={onClose}>{running ? "Close (it goes on)" : "Close"}</Button>
        </div>
      </div>
    );
  }
  const problem = state.busy ? "Another person of this computer is adding a server right now." : formProblem(form, state);
  const warn = state.kit ? !!state.kit.olderThan : !!state.note;
  if (key) {
    return (
      <div className={box} role="dialog" aria-label="Add a server" data-server-add="confirm">
        <p className="text-sm">This is the identity <span className="font-medium">{key.address}</span> shows. Open your server&apos;s page at the company you rent it from, start its console and paste this line: <code className="break-all">ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub</code>. The answer must contain the same text as below. If it does not, stop: you may be talking to another computer.</p>
        <p className="break-all rounded border bg-muted p-2 font-mono text-sm" data-server-fingerprint>{key.fingerprint}</p>
        <p className="text-sm text-muted-foreground">BattalionOS is then installed with full rights on that server, with Docker, and answers at https://{form.domain.trim().toLowerCase()}. Ports 80 and 443 must be open.</p>
        {error && <p className="text-sm text-danger" role="alert">{error}</p>}
        <div className="flex gap-2">
          <Button size="sm" disabled={busy} onClick={start} data-server-start>It is the same: set it up</Button>
          <Button size="sm" variant="outline" onClick={() => setKey(null)}>Back</Button>
        </div>
      </div>
    );
  }
  return (
    <div className={box} role="dialog" aria-label="Add a server" data-server-add="form">
      <p className="text-xs text-muted-foreground">For a new, empty server with Debian or Ubuntu. This computer sends BattalionOS to it and pairs with it; you type nothing there.</p>
      <ul className="list-disc pl-4 text-xs text-muted-foreground" data-server-needs>
        <li>The server needs a name of its own that leads to it already. At the company where you bought the name, set an A record with this server&apos;s address.</li>
        <li>The server needs the internet, for Docker, its web server and the certificate.</li>
      </ul>
      <div className="flex flex-wrap gap-3">
        <div className="min-w-48 flex-1"><Field id="srv-address" label="Address"><Input id="srv-address" value={form.address} placeholder="203.0.113.5" autoComplete="off" onChange={(e) => set({ address: e.target.value })} /></Field></div>
        <div className="w-20"><Field id="srv-port" label="SSH port"><Input id="srv-port" value={form.port} inputMode="numeric" autoComplete="off" onChange={(e) => set({ port: e.target.value })} /></Field></div>
        <div className="w-32"><Field id="srv-user" label="User"><Input id="srv-user" value={form.user} autoComplete="off" onChange={(e) => set({ user: e.target.value })} /></Field></div>
      </div>
      <Field id="srv-domain" label="The server's own name" hint="A name that leads to this address already (its A record). The certificate is made for it.">
        <Input id="srv-domain" value={form.domain} placeholder="os.example.com" autoComplete="off" onChange={(e) => set({ domain: e.target.value })} />
      </Field>
      <div className="space-y-1">
        <p className="text-sm font-medium" id="srv-signin">Sign in with</p>
        <ToggleGroup type="single" variant="outline" value={form.signIn} onValueChange={(v) => v && set({ signIn: v as SignIn, password: "" })} aria-labelledby="srv-signin">
          <ToggleGroupItem className={CHOSEN} value="key">This computer's key</ToggleGroupItem>
          <ToggleGroupItem className={CHOSEN} value="agent">My SSH agent</ToggleGroupItem>
          <ToggleGroupItem className={CHOSEN} value="password">Password</ToggleGroupItem>
        </ToggleGroup>
        <p className="text-xs text-muted-foreground">Not sure? Choose Password.</p>
      </div>
      {form.signIn === "key" && (state.key
        ? <CopyLine label="Give this key to your provider when you make the server, or add it there once with this line:" first={state.key} text={allowKeyCommand(state.key)} />
        : <p className="text-xs text-muted-foreground">Open your keystore (Settings &gt; Keystore): this computer's key is kept there.</p>)}
      {form.signIn === "agent" && <p className="text-xs text-muted-foreground">The agent signs; BattalionOS never sees your keys or their files.</p>}
      {form.signIn === "password" && (
        <Field id="srv-password" label="Password" hint="Used for this one time. It is not kept.">
          <Input id="srv-password" type="password" value={form.password} autoComplete="off" onChange={(e) => set({ password: e.target.value })} />
        </Field>
      )}
      <p className={`text-xs ${warn ? "text-warn" : "text-muted-foreground"}`} data-server-kit>
        {state.kit ? kitText(state.kit) : (state.note ?? "Looking for the server kit…")}
      </p>
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
      {problem && form.address && <p className="text-xs text-muted-foreground" data-server-problem>{problem}</p>}
      <div className="flex flex-wrap gap-2">
        <Button size="sm" disabled={busy || !!problem || !state.kit} onClick={() => (setBusy(true), setError(null), void call("key", addressFields(form)).then((k) => setKey(k as ServerKey), (e) => setError(plain(e))).finally(() => setBusy(false)))} data-server-next>{busy ? "Asking the server…" : "Next"}</Button>
        <Button size="sm" variant="outline" onClick={onClose}>Cancel</Button>
        <Button size="sm" variant="ghost" disabled={busy || !state.kit} onClick={() => void act(call("save", { domain: form.domain.trim() }).then((r) => (r as { started: boolean }).started && setAgain(false)))} data-server-save>Save the kit as a file…</Button>
      </div>
    </div>
  );
}

const ICON = { done: Check, now: CircleDashed, failed: CircleX, waiting: Circle } as const;
const TONE = { done: "text-ok", now: "text-foreground", failed: "text-danger", waiting: "text-muted-foreground" } as const;

export function JobView({ job }: { job: ServerJob }) {
  if (job.kind === "save") {
    return (
      <div className="flex flex-col gap-2 text-sm">
        {job.running && <><p role="status">Getting the server kit…</p><ProgressLine value={job.percent} /></>}
        {job.error && <p className="text-danger" role="alert">{job.error.text}</p>}
        {job.saved && (
          <>
            <p data-server-saved>Saved as <span className="font-medium break-all">{job.saved.file}</span> in <span className="break-all">{job.saved.folder}</span>.</p>
            <CopyLine label="Copy it to the server, and run this line in the same folder there. At the end it prints a pairing link for “Add a computer”." text={job.saved.command} />
          </>
        )}
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-2 text-sm">
      <p className="font-medium">{job.peer ? `${job.peer.name} is set up and paired.` : `Setting up ${job.domain || job.host}`}</p>
      <ul className="flex flex-col gap-1">
        {stepsOf(job).map((s) => {
          const Icon = ICON[s.state];
          return (
            <li key={s.step} className={`flex items-center gap-2 ${TONE[s.state]}`} data-server-step={s.step} data-state={s.state}>
              <Icon className="size-4 shrink-0" aria-hidden />
              <span>{s.text}{s.state === "now" && job.percent !== null && ` ${job.percent}%`}</span>
              <span className="sr-only">{{ done: "done", now: "now", failed: "failed", waiting: "not yet" }[s.state]}</span>
            </li>
          );
        })}
      </ul>
      {job.running && <ProgressLine value={job.percent} />}
      {job.error && <p className="whitespace-pre-wrap text-danger" role="alert" data-server-error={job.error.code}>{job.error.text}</p>}
      {job.peer && <p className="text-muted-foreground">Use “Set up for sites” on its row to make it ready for websites.</p>}
      {job.lines.length > 0 && (
        <details open={job.running || !!job.error}>
          <summary className="cursor-pointer text-xs text-muted-foreground">What the server says</summary>
          <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap rounded border bg-muted p-2 text-xs" data-server-lines>{job.lines.join("\n")}</pre>
        </details>
      )}
    </div>
  );
}

/** The server shows another identity than before: forgetting the old one is asked for, never offered as the way on. */
function ForgetKey({ host, disabled, onForget }: { host: string; disabled: boolean; onForget: () => void }) {
  const [asked, setAsked] = useState(false);
  return asked
    ? <Button size="sm" variant="destructive" disabled={disabled} onClick={() => (setAsked(false), onForget())} data-server-forget>I set {host} up anew: forget its old identity</Button>
    : <Button size="sm" variant="outline" disabled={disabled} onClick={() => setAsked(true)}>I set this server up anew…</Button>;
}

function CopyLine({ label, first, text }: { label: string; first?: string; text: string }) {
  const [copied, setCopied] = useState("");
  const copy = (what: string, name: string) => void navigator.clipboard?.writeText(what).then(() => setCopied(name), () => setCopied(""));
  return (
    <div className="flex flex-col gap-1 text-xs">
      <p className="text-muted-foreground">{label}</p>
      <code className="max-h-24 select-all overflow-auto break-all rounded border bg-muted p-2">{text}</code>
      <div className="flex gap-2">
        {first && <Button size="sm" variant="outline" onClick={() => copy(first, "key")}>{copied === "key" ? "Copied" : "Copy the key"}</Button>}
        <Button size="sm" variant="outline" onClick={() => copy(text, "line")}>{copied === "line" ? "Copied" : "Copy the line"}</Button>
      </div>
    </div>
  );
}
