// SPDX-License-Identifier: MPL-2.0
// BOS-ARMORY-APP-1: the PHONE's built-in Armory panel (the desktop opens the Armory app instead; the phone moves to it later). The Armory window: Browse and Installed lists, an app page with Install, Update, Roll back and Remove (real progress, the error text
// and Retry), and an offline notice. An install that succeeds puts the icon on the desktop by itself; the page then offers Open.
import { ArrowLeft, Boxes, CloudOff, Monitor, QrCode, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button, Chip, ConfirmBlock, EmptyState, Input, ListRow, ProgressLine, RefusalBanner, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Tabs, TabsContent, TabsList, TabsTrigger } from "../kit";
import { noticesText, type NoticesState } from "./phoneNotices";
import { AppIcon } from "./AppIcon";
import type { ArmoryOp, FolderRequest, FolderResult, LocalRepo, SourceAccept } from "./os";
import { personalIds, SHARE_TEXT, SHARE_URL } from "./personal";
import { tabSwitched } from "./pcNotices";
import { DEV_INSTALLS_HINT, DEV_INSTALLS_LABEL, looksLikePair, pcAppIds, pcInstallText, pcStatusText, PC_HOW, PC_HOW_SCAN, PC_INTRO, PC_OFFLINE, type PcListing, type PcSourcesInfo } from "./yourPc";
import { offerOf, pairConfirmText } from "./pairLink";
import { INSTALL_FROM_FILE, INSTALL_FROM_FILE_HINT } from "./packageIn";
import { confirmText, isRefusal, osRowActions, withoutCode, OS_ROW, type OsPhase, type OsUpdateInfo } from "./osUpdate";
import type { AutoUpdateInfo, Os } from "./os";
import { appView, availableOf, browseIds, channelNoteOf, channelsOf, channelText, desktopIds, iconOf, labelOf, offline, pendingOf, previousOf, progressOf, folderProgressId, sourceLabel, switchConfirmText, switchesOf, testOfferOf, waitText, type Model } from "./store";

export interface ArmoryActions {
  install(id: string): void;
  update(id: string): void;
  /** UPDATE-LIVE-1 "Update now": the app checkpoints at once and is updated. */
  updateNow(id: string): void;
  /** UPDATE-LIVE-1 "Later": the update applies by itself at the app's next start or idle moment. */
  later(id: string): void;
  rollback(id: string): void;
  /** ARMORY-CHANNEL-SWITCH: move the app to another channel (installs nothing). */
  setChannel(id: string, channel: string): void;
  /** KEY-MISMATCH-UPDATE-1: install another publisher's version and pin its key (after the fingerprint confirm). */
  switchSource?(id: string, source: string, fingerprint: string): void;
  /** TRUST-1: the person accepted an app from another source: run `op` again with that answer. */
  acceptSource?(id: string, op: ArmoryOp, accept: { source: string; fingerprint: string; powers: string[] }): void;
  remove(id: string): void;
  /** Clears a failed action's error. */
  dismiss(id: string): void;
  open(id: string): void;
  reload(): void;
  close(): void;
}

const VERB: Record<ArmoryOp, string> = { install: "Install", update: "Update", rollback: "Roll back", remove: "Remove" };

function StateChip({ m, id }: { m: Model; id: string }) {
  const v = appView(m, id);
  const op = m.ops[id];
  if (op?.kind === "working") return <Chip tone="blue">{progressOf(m, id)?.text ?? `${VERB[op.op]}…`}</Chip>;
  if (v.kind === "installed" && pendingOf(m, id)) return <Chip tone="amber">Updates to {pendingOf(m, id)} when idle</Chip>;
  if (v.kind === "installed") return <Chip tone={availableOf(m, id) ? "amber" : "green"}>{availableOf(m, id) ? `Update ${availableOf(m, id)}` : v.running && !(m.ended ?? []).includes(id) ? "Running" : "Installed"}</Chip>;
  if (v.kind === "installing") return <Chip tone="blue">{v.stage}…</Chip>;
  if (v.kind === "failed") return <Chip tone="red">Failed</Chip>;
  if (v.kind === "incompatible") return <Chip tone="neutral">Not compatible</Chip>;
  if (v.kind === "unavailable") return <Chip tone="neutral">Not available</Chip>;
  return null;
}

/** The real progress of whatever is running for this app: a filling bar while bytes are known, a moving one for the other steps. */
function Progress({ m, id, fallback }: { m: Model; id: string; fallback: string }) {
  const p = progressOf(m, id);
  return (
    <div className="flex flex-col gap-1" aria-live="polite">
      <ProgressLine value={p?.percent ?? null} />
      <span className="text-xs text-muted-foreground">{p?.text ?? `${fallback}…`}</span>
    </div>
  );
}

/** A failed update, rollback or remove: the Armory's text, Retry (same action again) and Dismiss. */
function OpError({ m, id, a }: { m: Model; id: string; a: ArmoryActions }) {
  const op = m.ops[id];
  if (op?.kind === "not-ready") {
    // UPDATE-LIVE-1: not a failure. The new version is downloaded; the app is still working and keeps working.
    return (
      <div className="flex flex-col gap-1" role="status">
        <span className="text-sm">{waitText(labelOf(m, id), op.reason, op.etaMs)} Version {op.version} is downloaded and ready.</span>
        <div className="flex gap-2">
          <Button size="sm" onClick={() => a.updateNow(id)}>
            Update now
          </Button>
          <Button size="sm" variant="outline" onClick={() => a.later(id)}>
            Later
          </Button>
        </div>
      </div>
    );
  }
  if (op?.kind === "source") {
    // TRUST-1: not a refusal: the app comes from another source. Accept = the same action with the answer; Cancel = nothing changes.
    return (
      <ConfirmBlock
        label="Different source"
        text={op.message}
        confirm="Accept"
        onConfirm={() => (a.acceptSource ? a.acceptSource(id, op.op, { source: op.source, fingerprint: op.fingerprint, powers: op.powers }) : a.dismiss(id))}
        onCancel={() => a.dismiss(id)}
      />
    );
  }
  if (op?.kind !== "failed") return null;
  const retry = { install: a.install, update: a.update, rollback: a.rollback, remove: a.remove }[op.op];
  return (
    <div className="flex flex-col gap-1">
      <RefusalBanner text={`${VERB[op.op]} failed: ${op.error}`} onDismiss={() => a.dismiss(id)} />
      <Button size="sm" variant="outline" className="self-start" onClick={() => retry(id)}>
        Retry
      </Button>
    </div>
  );
}

/** ARMORY-LOCAL-2: what "Install from folder…" can do (the host's os_install_from_folder). */
export interface FolderActions {
  install(req: FolderRequest): Promise<FolderResult>;
  /** An app was installed or replaced: the lists are read again. */
  changed(): void;
  /** REF-UI-5: the host answered for this app: its op state (and the progress it reported) ends, like any app op. */
  settled?(id: string): void;
  /** DEV-INSTALL-1 (Android): open the system file picker for a .bosapp; it arrives as `incoming`. Present: the phone's
   *  "Install from file" bar replaces the desktop's folder buttons. */
  pick?(): void;
  /** DEV-INSTALL-1 (Android): the latest package handed over (opened with BattalionOS, shared, or picked); `n` grows each time. */
  incoming?: { path: string; name: string; n: number } | { error: string; n: number } | null;
}

/** ARMORY-LOCAL-2: run one folder install, asking for each confirm the host needs, then report. */
function useFolderInstall(f: FolderActions | undefined, m: Model) {
  const [ask, setAsk] = useState<{ req: FolderRequest; message: string; kind: "unsigned" | "replacesCatalog" | "differentSource"; accept?: SourceAccept } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // REF-UI-5: reports already in the model when this run started (a failed earlier run's) are not this run's.
  const before = useRef<string[]>([]);
  const run = (req: FolderRequest) => {
    if (!f) return;
    before.current = Object.keys(m.progress);
    setBusy(true);
    setError(null);
    setDone(null);
    f.install(req).then(
      (r) => {
        setBusy(false);
        if ("confirm" in r) setAsk({ req: { ...req, path: r.path }, message: r.message, kind: r.confirm, accept: r.confirm === "differentSource" ? { id: r.id, source: r.source, fingerprint: r.fingerprint, powers: r.powers ?? [] } : undefined });
        else if ("ok" in r) {
          setAsk(null);
          f.settled?.(r.id);
          setDone(r.from ? `${r.id} ${r.version} installed from the folder (was ${r.from}).` : `${r.id} ${r.version} installed from the folder.`);
          f.changed();
        }
      },
      (e) => {
        setBusy(false);
        setError(String(e));
      },
    );
  };
  // The person answered: the ask goes at once (a further ask from the host shows again); the progress takes its place.
  const agree = () => {
    if (!ask) return;
    setAsk(null);
    run(ask.kind === "unsigned" ? { ...ask.req, allowUnsigned: true } : ask.kind === "differentSource" ? { ...ask.req, accept: ask.accept } : { ...ask.req, replaceCatalog: true });
  };
  const view = (
    <>
      {busy && <Progress m={m} id={folderProgressId(m, [OS_ROW, ...before.current]) ?? ""} fallback="Installing" />}
      {error && <RefusalBanner text={`Not installed: ${error}`} onDismiss={() => setError(null)} />}
      {done && (
        <div role="status" className="rounded-lg border bg-card p-2 text-xs text-muted-foreground">
          {done}
        </div>
      )}
      {ask && (
        <div role="alertdialog" aria-label={ask.kind === "unsigned" ? "Unsigned local app" : ask.kind === "differentSource" ? "Different source" : "Replace the catalog app"} className="flex flex-col gap-2 rounded-lg border bg-card p-3 text-sm">
          <span className="font-medium">{ask.kind === "unsigned" ? "Unsigned local app" : ask.kind === "differentSource" ? "Different source" : "Replace the catalog app?"}</span>
          <span>{ask.message}</span>
          <span className="truncate font-mono text-xs text-muted-foreground">{ask.req.path}</span>
          <div className="flex gap-2">
            <Button size="sm" variant={ask.kind === "unsigned" ? "destructive" : "default"} onClick={agree}>
              {ask.kind === "unsigned" ? "Install anyway" : ask.kind === "differentSource" ? "Accept" : "Replace it"}
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setAsk(null)}>
              Cancel
            </Button>
          </div>
        </div>
      )}
    </>
  );
  return { run, view, busy };
}

/** ARMORY-LOCAL-2: the "Install from folder…" bar (a folder, or a .bosapp package file). */
function InstallFromFolder({ f, m }: { f: FolderActions; m: Model }) {
  const { run, view, busy } = useFolderInstall(f, m);
  const [refused, setRefused] = useState<string | null>(null);
  // DEV-INSTALL-1: a package handed over by the phone (open with, share, the picker) runs the same checked install.
  useEffect(() => {
    const p = f.incoming;
    if (!p) return;
    if ("path" in p) {
      setRefused(null);
      run({ path: p.path });
    } else setRefused(p.error);
  }, [f.incoming?.n]);
  if (f.pick) {
    return (
      <div className="flex flex-col gap-2" data-install-from-file>
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="outline" disabled={busy} onClick={() => f.pick!()}>
            {INSTALL_FROM_FILE}
          </Button>
          <span className="text-xs text-muted-foreground">{INSTALL_FROM_FILE_HINT}</span>
        </div>
        {refused && <RefusalBanner text={refused} onDismiss={() => setRefused(null)} />}
        {view}
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-2" data-install-from-folder>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="outline" disabled={busy} onClick={() => run({})}>
          Install from folder…
        </Button>
        <Button size="sm" variant="ghost" disabled={busy} onClick={() => run({ file: true })}>
          Package file…
        </Button>
        <span className="text-xs text-muted-foreground">An app you built: its folder, its dist folder, or the .bosapp.</span>
      </div>
      {view}
    </div>
  );
}

function AppPage({ m, id, a, back, folder }: { m: Model; id: string; a: ArmoryActions; back: () => void; folder?: FolderActions }) {
  const local = m.installed.find((x) => x.id === id)?.local;
  const reinstall = useFolderInstall(folder, m);
  const v = appView(m, id);
  const op = m.ops[id];
  const entry = m.catalog?.apps.find((c) => c.id === id);
  const newer = availableOf(m, id);
  const prev = previousOf(m, id);
  const channels = channelsOf(m, id);
  const channel = m.installed.find((x) => x.id === id)?.channel || "stable";
  const note = channelText(channelNoteOf(m, id));
  const busy = op?.kind === "working" || v.kind === "installing";
  const [confirm, setConfirm] = useState(false);
  // KEY-MISMATCH-UPDATE-1: another publisher's versions (a Dev local repo, or the release after a test version): a switch, never an update.
  const switches = v.kind === "installed" && a.switchSource ? switchesOf(m, id).filter((s) => s.fingerprint && s.version && !s.unavailable) : [];
  const [ask, setAsk] = useState<string | null>(null);
  const asking = switches.find((s) => s.source === ask);
  return (
    <div className="flex flex-col gap-3 p-4">
      <Button variant="ghost" size="sm" className="self-start" onClick={back}>
        <ArrowLeft /> Back
      </Button>
      <div className="flex items-center gap-3">
        <span className="grid size-12 shrink-0 place-items-center rounded-xl border bg-card text-muted-foreground">
          <AppIcon icon={iconOf(m, id)} />
        </span>
        <div className="min-w-0">
          <h2 className="truncate text-lg font-semibold">{labelOf(m, id)}</h2>
          {(entry?.publisher || entry?.summary) && <p className="truncate text-xs text-muted-foreground">{[entry.publisher, entry.summary].filter(Boolean).join(" · ")}</p>}
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <span className="font-mono">{id}</span>
        {entry && !entry.fromLocalRepo && <span>· from {entry.source}</span>}
        {entry?.fromLocalRepo && <Chip tone="blue">{entry.label ?? "Local, built on this machine"}</Chip>}
        {entry?.fromLocalRepo && <span>· {entry.source.replace(/^local:/, "")}</span>}
        {local && <Chip tone="blue">Local</Chip>}
        {local && <span className="truncate">· from {local.path}{local.signing === "trusted" ? "" : " (unsigned)"}</span>}
        {v.kind === "installed" && <span>· version {v.version}</span>}
        {v.kind !== "installed" && entry?.version && <span>· latest {entry.version}</span>}
        <StateChip m={m} id={id} />
      </div>
      {v.kind === "installed" && channels.length > 0 && <ChannelPicker id={id} channels={channels} channel={channel} note={note} disabled={busy} onPick={(c) => a.setChannel(id, c)} />}
      {busy && <Progress m={m} id={id} fallback={op?.kind === "working" ? VERB[op.op] : v.kind === "installing" ? v.stage : "Working"} />}
      {v.kind === "failed" && !op && <RefusalBanner text={`Install failed: ${v.error}`} onDismiss={() => a.dismiss(id)} />}
      <OpError m={m} id={id} a={a} />
      {reinstall.view}
      {asking && !busy && (
        <ConfirmBlock
          label={`Switch ${labelOf(m, id)} to ${sourceLabel(asking.source)}`}
          text={switchConfirmText(labelOf(m, id), asking)}
          confirm={asking.newer ? "Install test version" : "Switch"}
          onConfirm={() => {
            setAsk(null);
            a.switchSource?.(id, asking.source, asking.fingerprint!);
          }}
          onCancel={() => setAsk(null)}
        />
      )}
      {switches.length > 0 && !busy && (
        <div className="flex flex-col gap-1 text-sm" data-switches={id}>
          <span className="text-xs text-muted-foreground">Other publishers (switch source)</span>
          {switches.map((s) => (
            <div key={s.source} className="flex flex-wrap items-center gap-2">
              <Button size="sm" variant="outline" onClick={() => setAsk(s.source)}>
                {s.newer ? `Test version ${s.version} from ${sourceLabel(s.source)}` : `Switch to ${sourceLabel(s.source)} (${s.version})`}
              </Button>
              <span className="font-mono text-xs text-muted-foreground">key {s.fingerprint}</span>
            </div>
          ))}
        </div>
      )}
      {confirm && !busy && (
        <ConfirmBlock
          label={`Remove ${labelOf(m, id)}`}
          text={`Remove ${labelOf(m, id)}? Its data stays, so installing it again finds it.`}
          confirm="Remove"
          destructive
          onConfirm={() => {
            setConfirm(false);
            a.remove(id);
          }}
          onCancel={() => setConfirm(false)}
        />
      )}
      <div className="flex flex-wrap gap-2">
        {v.kind === "available" && <Button onClick={() => a.install(id)}>Install</Button>}
        {v.kind === "failed" && !op && <Button onClick={() => a.install(id)}>Retry</Button>}
        {v.kind === "installed" && !busy && <Button onClick={() => a.open(id)}>Open</Button>}
        {v.kind === "installed" && !busy && newer && !note && <Button variant="secondary" onClick={() => a.update(id)}>Update to {newer}</Button>}
        {v.kind === "installed" && !busy && prev && (
          <Button variant="outline" onClick={() => a.rollback(id)}>
            Roll back to {prev}
          </Button>
        )}
        {v.kind === "installed" && !busy && local && folder && (
          <Button variant="outline" disabled={reinstall.busy} onClick={() => reinstall.run({ path: local.path })}>
            Reinstall from folder
          </Button>
        )}
        {(v.kind === "installed" || v.kind === "failed") && !busy && (
          <Button variant="outline" onClick={() => setConfirm(true)}>
            Remove
          </Button>
        )}
        {v.kind === "unavailable" && <span className="text-sm text-muted-foreground">{v.reason}</span>}
        {v.kind === "incompatible" && <span className="text-sm text-muted-foreground">This app needs a different BattalionOS version.</span>}
      </div>
    </div>
  );
}

/** ARMORY-CHANNEL-SWITCH: the channel an installed app follows. Switching installs nothing; the note says when the channel has
 *  no build yet or is behind the installed version (then no update is offered). */
export function ChannelPicker({ id, channels, channel, note, disabled, onPick }: { id: string; channels: string[]; channel: string; note: string | null; disabled?: boolean; onPick: (c: string) => void }) {
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm">
      <span className="text-muted-foreground">Channel</span>
      <Select value={channel} disabled={disabled} onValueChange={(c) => c !== channel && onPick(c)}>
        <SelectTrigger size="sm" aria-label={`Channel of ${id}`} className="w-36">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {channels.map((c) => (
            <SelectItem key={c} value={c}>
              {c}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {note && <span className="text-xs text-muted-foreground">{note}</span>}
    </div>
  );
}

/** What the BattalionOS row needs: what the OS knows, how the last action went, and the two things it can do. */
export interface OsRowProps {
  info: OsUpdateInfo | null;
  phase: OsPhase;
  install(): void;
  dismiss(): void;
  /** BOS-NIGHTLY-CHANNEL-1: pick the OS's update channel (the app pages' channel picker). */
  setChannel?(channel: string): void;
  /** AUTO-UPDATE-1: "Install updates automatically": read and change this device's choice. */
  auto?: { get(): Promise<AutoUpdateInfo>; set(patch: Parameters<NonNullable<Os["autoUpdateSet"]>>[0]): Promise<AutoUpdateInfo> };
}

/** AUTO-UPDATE-1: Settings > Updates for BattalionOS and its apps, per device. */
function AutoUpdateBlock({ auto }: { auto: NonNullable<OsRowProps["auto"]> }) {
  const [v, setV] = useState<AutoUpdateInfo | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    void auto.get().then(setV, (e) => setErr(String(e)));
  }, [auto]);
  if (!v) return err ? <p className="px-1 text-xs text-muted-foreground">{err}</p> : null;
  const save = (p: Parameters<typeof auto.set>[0]) => void auto.set(p).then(setV, (e) => setErr(String(e)));
  const hour = (x: number | null) => (x === null ? "" : String(x));
  const quiet = (s: string, e: string) => {
    const a = s === "" ? NaN : Number(s);
    const b = e === "" ? NaN : Number(e);
    save({ quietStart: Number.isFinite(a) ? a : -1, quietEnd: Number.isFinite(b) ? b : -1 });
  };
  return (
    <div className="flex flex-col gap-2 rounded-lg border bg-card p-3 text-sm" data-auto-update>
      <span className="font-medium">Install updates automatically</span>
      <label className="flex items-center justify-between gap-2">
        <span>BattalionOS{v.realHome ? "" : " (off in a test home)"}</span>
        <Switch checked={v.os} onCheckedChange={(on) => save({ os: on })} aria-label="Update BattalionOS automatically" />
      </label>
      <label className="flex items-center justify-between gap-2">
        <span>Apps</span>
        <Switch checked={v.apps} onCheckedChange={(on) => save({ apps: on })} aria-label="Update apps automatically" />
      </label>
      <label className="flex items-center justify-between gap-2">
        <span>Only when I am away from the PC</span>
        <Switch checked={v.idleOnly} onCheckedChange={(on) => save({ idleOnly: on })} aria-label="Update only when idle" />
      </label>
      <span className="flex items-center justify-between gap-2">
        <span>Quiet hours (0 to 23, local time)</span>
        <span className="flex items-center gap-1">
          <Input className="w-14" inputMode="numeric" aria-label="Quiet hours start" value={hour(v.quietStart)} onChange={(e) => quiet(e.target.value, hour(v.quietEnd))} />
          <span>to</span>
          <Input className="w-14" inputMode="numeric" aria-label="Quiet hours end" value={hour(v.quietEnd)} onChange={(e) => quiet(hour(v.quietStart), e.target.value)} />
        </span>
      </span>
    </div>
  );
}

/** BOS-30: BattalionOS itself in Installed. Not an app: its version, "Update to X" (confirmed in words), progress, a plain error with
 *  Dismiss while the one button reads "Try again". No Open, no Remove. ARMORY-OSROW-1: the button alone says an update is there (no
 *  second "Update X" chip). */
function OsRow({ m, os }: { m: Model; os: OsRowProps }) {
  const [confirm, setConfirm] = useState(false);
  if (!os.info) return null;
  const info = os.info;
  const working = os.phase.kind === "working" || info.installing;
  const actions = osRowActions(info, os.phase);
  return (
    <div className="flex flex-col gap-1" data-installed={OS_ROW}>
      <ListRow
        row={{ id: OS_ROW, title: "BattalionOS", subtitle: `version ${info.current}` }}
        icon={<Boxes className="size-5" />}
        trailing={
          <span className="flex items-center gap-1">
            {working && <Chip tone="blue">{progressOf(m, OS_ROW)?.text ?? "Updating…"}</Chip>}
            {!info.available && !working && <Chip tone="green">Up to date</Chip>}
            {actions.map((label) => (
              <Button key={label} size="xs" onClick={() => setConfirm(true)} aria-label={label}>
                {label}
              </Button>
            ))}
          </span>
        }
      />
      {confirm && !working && (
        <div role="alertdialog" aria-label="Update BattalionOS" className="flex flex-col gap-2 rounded-lg border bg-card p-3">
          <p className="text-sm">{confirmText(info)}</p>
          <div className="flex gap-2">
            <Button
              size="sm"
              onClick={() => {
                setConfirm(false);
                os.install();
              }}
            >
              Update and restart
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setConfirm(false)}>
              Cancel
            </Button>
          </div>
        </div>
      )}
      {os.setChannel && (info.channels ?? []).length > 1 && <ChannelPicker id={OS_ROW} channels={info.channels!} channel={info.channel ?? "stable"} note={null} disabled={working} onPick={(c) => os.setChannel!(c)} />}
      {os.auto && <AutoUpdateBlock auto={os.auto} />}
      {working && <Progress m={m} id={OS_ROW} fallback="Updating" />}
      {os.phase.kind === "failed" && (
        <RefusalBanner text={`${isRefusal(os.phase.error) ? "Update refused" : "Update failed"}: ${withoutCode(os.phase.error)}`} onDismiss={os.dismiss} />
      )}
      {info.error && !working && <p className="px-1 text-xs text-muted-foreground" data-os-check-error>{info.error}</p>}
    </div>
  );
}

/** PCREPO-5: a pairing text that reached the phone by a deep link; `n` grows with each, so the same link twice asks twice. */
export interface PairOfferIn {
  text: string;
  n: number;
}

export function Armory({ m, a, osRow, repos, folder, pc, pairOffer, pcTab, focus, pcCount = 0 }: { /** ARMORY-PC-1: "Connect to PC": open Your PC (a new value each time). */ pcTab?: number | null; m: Model; a: ArmoryActions; osRow?: OsRowProps; repos?: LocalRepoActions; folder?: FolderActions; pc?: PcActions; pairOffer?: PairOfferIn | null; /** PCREPO-6: a tapped "New from your PC" notice: open this app's entry. */ focus?: { id: string; n: number } | null; /** Notices still waiting (the badge on Your PC). */ pcCount?: number }) {
  const [page, setPage] = useState<string | null>(focus?.id ?? null);
  // PCREPO-5: a deep link opens the Your PC tab (and leaves an app page) so its confirm is in view.
  const [tab, setTab] = useState((pc && (pairOffer || pcTab)) || focus ? "pc" : "browse");
  useEffect(() => {
    if (pc && pcTab) {
      setPage(null);
      setTab("pc");
    }
  }, [pcTab]);
  useEffect(() => {
    if (pc && pairOffer) {
      setPage(null);
      setTab("pc");
    }
  }, [pairOffer?.n]);
  useEffect(() => {
    if (focus) setPage(focus.id);
  }, [focus?.n]);
  // DEV-INSTALL-1: a package handed over by the phone opens the Installed tab, where its install and confirm show.
  useEffect(() => {
    if (folder?.incoming) {
      setPage(null);
      setTab("installed");
    }
  }, [folder?.incoming?.n]);
  // PCREPO-6: switching to Your PC asks the PC again.
  const pickTab = (t: string) => {
    setTab(t);
    if (pc) tabSwitched(t, pc.changed);
  };
  const off = offline(m);
  const browse = browseIds(m);
  const installed = desktopIds(m);
  // ARMORY-OSROW-1: the count is the rows the tab shows, so the BattalionOS row counts when it is there.
  const installedCount = installed.length + (osRow?.info ? 1 : 0);
  const subtitle = (id: string) => {
    const inst = m.installed.find((x) => x.id === id);
    return inst ? `${id} · ${inst.version}` : id;
  };
  const icon = (id: string) => <AppIcon icon={iconOf(m, id)} className="size-5" />;
  const browseRow = (id: string) => (
    <button key={id} type="button" className="block w-full text-left" onClick={() => setPage(id)} aria-label={`Open ${labelOf(m, id)} page`}>
      <ListRow
        row={{ id, title: labelOf(m, id), subtitle: subtitle(id) }}
        icon={icon(id)}
        trailing={
          <span className="flex items-center gap-1">
            {m.catalog?.apps.find((c) => c.id === id)?.fromLocalRepo && <Chip tone="neutral">Local</Chip>}
            {m.catalog?.apps.find((c) => c.id === id)?.fromPc && <Chip tone="neutral">Your PC</Chip>}
            <StateChip m={m} id={id} />
          </span>
        }
      />
    </button>
  );
  // Installed rows carry their own buttons, so the row itself is not a button.
  const installedRow = (id: string) => {
    const op = m.ops[id];
    const busy = op?.kind === "working" || appView(m, id).kind === "installing";
    const newer = availableOf(m, id);
    const test = !newer && a.switchSource ? testOfferOf(m, id) : null;
    return (
      <div key={id} className="flex flex-col gap-1" data-installed={id}>
        <ListRow
          row={{ id, title: labelOf(m, id), subtitle: subtitle(id) }}
          icon={icon(id)}
          trailing={
            <span className="flex items-center gap-1">
              {m.installed.find((x) => x.id === id)?.personal && <Chip tone="neutral">Personal</Chip>}
              {m.installed.find((x) => x.id === id)?.local && <Chip tone="neutral">Local</Chip>}
              <StateChip m={m} id={id} />
              {!busy && newer && (
                <Button size="xs" onClick={() => a.update(id)} aria-label={`Update ${labelOf(m, id)}`}>
                  Update
                </Button>
              )}
              {!busy && test && (
                <Button size="xs" variant="outline" onClick={() => setPage(id)} aria-label={`Test version ${test.version} of ${labelOf(m, id)} from ${sourceLabel(test.source)}`}>
                  Test {test.version}
                </Button>
              )}
              <Button size="xs" variant="outline" onClick={() => setPage(id)} aria-label={`Open ${labelOf(m, id)} page`}>
                Details
              </Button>
              {!busy && (
                <Button size="xs" variant="ghost" onClick={() => setPage(id)} aria-label={`Remove ${labelOf(m, id)}`}>
                  Remove
                </Button>
              )}
            </span>
          }
        />
        {busy && <Progress m={m} id={id} fallback={op?.kind === "working" ? VERB[op.op] : "Working"} />}
        <OpError m={m} id={id} a={a} />
      </div>
    );
  };

  return (
    <section role="dialog" aria-label="Armory" className="absolute inset-4 z-10 mx-auto flex max-w-3xl flex-col overflow-hidden rounded-xl border bg-background shadow-2xl">
      <header className="flex items-center justify-between border-b px-4 py-2">
        <span className="flex items-center gap-2 font-medium">
          <Boxes className="size-4" /> Armory
        </span>
        <Button variant="ghost" size="icon-sm" aria-label="Close Armory" onClick={a.close}>
          <X />
        </Button>
      </header>
      {off.offline && (
        <div role="status" className="flex items-center justify-between gap-2 border-b bg-warn/10 px-4 py-2 text-xs text-warn">
          <span className="flex items-center gap-2">
            <CloudOff className="size-4" /> Offline{m.catalog ? ": showing the last saved list" : ""}. {off.reason}
          </span>
          <Button size="xs" variant="outline" onClick={a.reload}>
            Retry
          </Button>
        </div>
      )}
      <div className="min-h-0 flex-1 overflow-auto">
        {page ? (
          <AppPage m={m} id={page} a={a} back={() => setPage(null)} folder={folder} />
        ) : (
          <Tabs value={tab} onValueChange={pickTab} className="p-4">
            <TabsList>
              <TabsTrigger value="browse">Browse</TabsTrigger>
              <TabsTrigger value="installed">Installed ({installedCount})</TabsTrigger>
              <TabsTrigger value="mine">My apps ({personalIds(m.installed).length})</TabsTrigger>
              {repos && <TabsTrigger value="local">Local repos</TabsTrigger>}
              {pc && <TabsTrigger value="pc">Your PC{pcCount ? ` (${pcCount} new)` : ""}</TabsTrigger>}
            </TabsList>
            <TabsContent value="browse" className="mt-3 flex flex-col gap-2">
              {m.catalogLoading && !m.catalog && <ProgressLine value={null} />}
              {!m.catalog && m.catalogError && (
                <EmptyState icon={<CloudOff />} title="The app list could not be loaded" hint={m.catalogError} action={<Button size="sm" onClick={a.reload}>Retry</Button>} />
              )}
              {m.catalog && browse.length === 0 && <EmptyState icon={<Boxes />} title="No apps in the catalog yet" />}
              {browse.map(browseRow)}
            </TabsContent>
            <TabsContent value="installed" className="mt-3 flex flex-col gap-2">
              {folder && <InstallFromFolder m={m} f={folder} />}
              {osRow && <OsRow m={m} os={osRow} />}
              {installedCount === 0 && <EmptyState icon={<Boxes />} title="Nothing installed yet" hint="Install an app from Browse and it appears on the desktop." />}
              {installed.map(installedRow)}
            </TabsContent>
            <TabsContent value="mine" className="mt-3 flex flex-col gap-2">
              <MyApps m={m} a={a} details={setPage} />
            </TabsContent>
            {pc && (
              <TabsContent value="pc" className="mt-3 flex flex-col gap-2">
                <YourPc m={m} a={a} pc={pc} details={setPage} offer={pairOffer} />
              </TabsContent>
            )}
            {repos && (
              <TabsContent value="local" className="mt-3 flex flex-col gap-2">
                <LocalRepos r={repos} />
              </TabsContent>
            )}
          </Tabs>
        )}
      </div>
    </section>
  );
}

/** PCREPO-4: what the Your PC tab can do (the host's os_pc_* commands). */
export interface PcActions {
  list(): Promise<PcSourcesInfo>;
  pair(payload: string, deviceName: string): Promise<void>;
  /** PCREPO-5: the host's checks on an untrusted pairing text (deep link, scan): the PC's name for the confirm. Never pairs. */
  check(payload: string): Promise<{ name: string }>;
  /** PCREPO-5: open the code scanner (Android); the text, or null when cancelled. Absent: no Scan QR button. */
  scan?(): Promise<string | null>;
  unpair(id: string): Promise<void>;
  /** pcRepo.autoUpdate on: the host updates the apps from the PC that have a newer version; off: it does nothing. */
  autoUpdate(): Promise<void>;
  /** DEV-INSTALL-1: "Developer installs" on this device: `on` given sets it; answers the switch. Absent: no switch. */
  developerInstalls?(on?: boolean): Promise<boolean>;
  /** A PC was paired or unpaired, or it is time to ask the PC again: the catalog is read again. */
  changed(): void;
  /** PUSH-1 (Android): notices from the PC while BattalionOS is closed. Absent: no notices section. */
  notices?: { state: NoticesState | null; fast(on: boolean): void; permission(): void };
  /** OS-APPROVE-REMOTE-1 (phone): open the Approvals list (every request the paired PCs wait on, any kind). Absent: no button. */
  approvals?(): void;
}

/** PCREPO-4: "Add your PC" (paste the text under the PC's QR code), each paired PC with its status and Unpair, and the apps it
 *  offers. A new app always asks first; an update follows pcRepo.autoUpdate (off: the Update button). Offline: the last list. */
export function YourPc({ m, a, pc, details, offer }: { m: Model; a: ArmoryActions; pc: PcActions; details: (id: string) => void; offer?: PairOfferIn | null }) {
  const [info, setInfo] = useState<PcSourcesInfo | null>(null);
  const [text, setText] = useState("");
  const [device, setDevice] = useState("My phone");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [ask, setAsk] = useState<string | null>(null);
  const [unpair, setUnpair] = useState<string | null>(null);
  // PCREPO-5: a deep link or a scan, checked by the host; nothing pairs until the person taps Pair here.
  const [confirm, setConfirm] = useState<{ text: string; name: string } | null>(null);
  // DEV-INSTALL-1: turning Developer installs on asks first (its warning); off is at once.
  const [devAsk, setDevAsk] = useState(false);
  const setDev = (on: boolean) =>
    void pc.developerInstalls?.(on).then(
      () => {
        setDevAsk(false);
        setError(null);
        pc.changed();
        return load();
      },
      (e) => setError(String(e)),
    );
  const load = () => pc.list().then(setInfo, (e) => setError(String(e)));
  const take = (t: string | null) =>
    offerOf(t, (p) => pc.check(p)).then((o) => {
      if (o.kind === "confirm") {
        setError(null);
        setConfirm({ text: o.text, name: o.name });
      } else if (o.kind === "refused") {
        setConfirm(null);
        setError(o.error);
      }
    });
  useEffect(() => {
    if (offer) void take(offer.text);
  }, [offer?.n]);
  const scan = () => void pc.scan?.().then(take, (e) => setError(e instanceof Error ? e.message : String(e)));
  // The status is read again each time the catalog is (the catalog read is what asks the PC).
  useEffect(() => void load(), [m.catalog]);
  // PCREPO-6: the shell polls each PC (App.tsx, every pcRepo.pollMinutes); opening the tab runs the autoUpdate once (it does nothing while off).
  const paired = info?.sources.length ?? 0;
  useEffect(() => {
    if (paired) void pc.autoUpdate().catch(() => {});
  }, [paired]);
  const pair = (payload: string) => {
    setBusy(true);
    pc.pair(payload, device.trim() || "My phone").then(
      () => {
        setBusy(false);
        setError(null);
        setText("");
        setConfirm(null);
        pc.changed();
        pc.notices?.permission();
        return load();
      },
      (e) => {
        setBusy(false);
        setError(String(e));
      },
    );
  };
  // The live status from the catalog read wins over the one read before it.
  const status = (p: PcListing): PcListing => m.catalog?.pc?.find((x) => x.id === p.id) ?? p;
  const sources = (info?.sources ?? []).map(status);
  return (
    <div className="flex flex-col gap-2" data-your-pc>
      <p className="text-xs text-muted-foreground">{PC_INTRO}</p>
      {error && <RefusalBanner text={error} onDismiss={() => setError(null)} />}
      {confirm && (
        <ConfirmBlock
          label={`Pair with ${confirm.name}`}
          text={
            <span className="flex flex-col gap-2">
              {pairConfirmText(confirm.name)}
              <Input aria-label="Name for this phone" placeholder="This phone's name" value={device} onChange={(e) => setDevice(e.target.value)} />
              {busy && <ProgressLine value={null} />}
            </span>
          }
          confirm={busy ? "Pairing…" : "Pair"}
          onConfirm={() => {
            if (!busy) pair(confirm.text);
          }}
          onCancel={() => setConfirm(null)}
        />
      )}
      <form
        className="flex flex-col gap-2 rounded-lg border bg-card p-3"
        aria-label="Add your PC"
        onSubmit={(e) => {
          e.preventDefault();
          if (looksLikePair(text) && !busy) pair(text.trim());
        }}
      >
        <span className="flex items-center justify-between gap-2">
          <span className="text-sm font-medium">Add your PC</span>
          {pc.scan && (
            <Button type="button" size="sm" variant="outline" disabled={busy} onClick={scan}>
              <QrCode /> Scan QR
            </Button>
          )}
        </span>
        <span className="text-xs text-muted-foreground">{pc.scan ? PC_HOW_SCAN : PC_HOW}</span>
        <Input aria-label="Pairing code from your PC" placeholder="battalion://pair?v=2&…" value={text} onChange={(e) => setText(e.target.value)} />
        <div className="flex gap-2">
          <Input aria-label="This phone's name" placeholder="This phone's name" value={device} onChange={(e) => setDevice(e.target.value)} />
          <Button type="submit" size="sm" disabled={!looksLikePair(text) || busy}>
            {busy ? "Pairing…" : "Add your PC"}
          </Button>
        </div>
        {busy && <ProgressLine value={null} />}
      </form>
      {pc.notices?.state && sources.length > 0 && (
        <div className="flex flex-col gap-2 rounded-lg border bg-card p-3" aria-label="Notifications from your PC">
          <span className="flex items-center justify-between gap-2">
            <label htmlFor="pc-fast" className="text-sm font-medium">Check every minute</label>
            <Switch id="pc-fast" checked={pc.notices.state.fast} onCheckedChange={(on) => pc.notices!.fast(on)} aria-label="Check every minute" />
          </span>
          <span className="text-xs text-muted-foreground" role="status">{noticesText(pc.notices.state)}</span>
          {!pc.notices.state.permitted && (
            <div>
              <Button size="sm" variant="outline" onClick={() => pc.notices!.permission()}>Allow notifications</Button>
            </div>
          )}
        </div>
      )}
      {pc.approvals && sources.length > 0 && (
        <div className="flex items-center justify-between gap-2 rounded-lg border bg-card p-3" aria-label="Approvals from your PC">
          <span className="flex flex-col">
            <span className="text-sm font-medium">Approvals</span>
            <span className="text-xs text-muted-foreground">Installs, agents' app requests and plans your PC waits on.</span>
          </span>
          <Button size="sm" variant="outline" onClick={() => pc.approvals!()} data-pc-approvals-open>
            Open
          </Button>
        </div>
      )}
      {pc.developerInstalls && info && sources.length > 0 && (
        <div className="flex flex-col gap-2 rounded-lg border bg-card p-3" aria-label={DEV_INSTALLS_LABEL}>
          <span className="flex items-center justify-between gap-2">
            <label htmlFor="pc-dev-installs" className="text-sm font-medium">{DEV_INSTALLS_LABEL}</label>
            <Switch id="pc-dev-installs" checked={!!info.developerInstalls} onCheckedChange={(on) => (on ? setDevAsk(true) : setDev(false))} aria-label={DEV_INSTALLS_LABEL} />
          </span>
          <span className="text-xs text-muted-foreground">{DEV_INSTALLS_HINT}</span>
          {devAsk && (
            <ConfirmBlock label={`Turn on ${DEV_INSTALLS_LABEL}`} text={DEV_INSTALLS_HINT} confirm="Turn on" onConfirm={() => setDev(true)} onCancel={() => setDevAsk(false)} />
          )}
        </div>
      )}
      {info && sources.length === 0 && <EmptyState icon={<Monitor />} title="No PC paired yet" hint="Pair your PC above and its apps show here." />}
      {sources.map((p) => {
        const ids = pcAppIds(m.catalog, p.source);
        const offline = !p.online && !p.unpaired && (!!p.stale || !!p.error);
        return (
          <div key={p.id} className="flex flex-col gap-2" data-pc-source={p.id}>
            <ListRow
              row={{ id: p.id, title: p.name, subtitle: pcStatusText(p) }}
              icon={<Monitor className="size-5" />}
              trailing={
                <span className="flex items-center gap-1">
                  <Chip tone={p.unpaired ? "red" : p.online ? "green" : "amber"}>{p.unpaired ? "Unpaired" : p.online ? "Online" : "Offline"}</Chip>
                  <Button size="xs" variant="ghost" onClick={() => setUnpair(p.id)} aria-label={`Unpair ${p.name}`}>
                    Unpair
                  </Button>
                </span>
              }
            />
            {offline && (
              <div role="status" className="flex items-center justify-between gap-2 rounded-lg border bg-warn/10 px-3 py-2 text-xs text-warn">
                <span className="flex items-center gap-2">
                  <CloudOff className="size-4" /> {PC_OFFLINE}. Installed apps keep working{ids.length ? "; this is the last list it sent" : ""}.
                </span>
                <Button size="xs" variant="outline" onClick={pc.changed}>
                  Retry
                </Button>
              </div>
            )}
            {p.unpaired && p.error && <RefusalBanner text={p.error} onDismiss={() => {}} />}
            {unpair === p.id && (
              <ConfirmBlock
                label={`Unpair ${p.name}`}
                text={`Unpair ${p.name}? Apps installed from it stay on this phone but get no more updates until you pair again.`}
                confirm="Unpair"
                destructive
                onConfirm={() => {
                  setUnpair(null);
                  pc.unpair(p.id).then(
                    () => {
                      pc.changed();
                      return load();
                    },
                    (e) => setError(String(e)),
                  );
                }}
                onCancel={() => setUnpair(null)}
              />
            )}
            {!p.unpaired && ids.length === 0 && !offline && <EmptyState icon={<Boxes />} title={`Nothing in ${p.name}'s My apps yet`} hint="Apps you or an agent publish on the PC show here." />}
            {ids.map((id) => {
              const entry = m.catalog?.apps.find((c) => c.id === id);
              const installed = appView(m, id).kind === "installed";
              const working = m.ops[id]?.kind === "working" || appView(m, id).kind === "installing";
              const newer = availableOf(m, id);
              return (
                <div key={id} className="flex flex-col gap-1 pl-2" data-pc-app={id}>
                  <ListRow
                    row={{ id, title: labelOf(m, id), subtitle: `${entry?.publisher ? `by ${entry.publisher} · ` : ""}${entry?.version ?? id}` }}
                    icon={<AppIcon icon={iconOf(m, id)} className="size-5" />}
                    trailing={
                      <span className="flex items-center gap-1">
                        {entry?.testKey && <Chip tone="amber">Test app</Chip>}
                        <StateChip m={m} id={id} />
                        {!installed && !working && entry?.compatible !== false && !entry?.unavailable && (
                          <Button size="xs" disabled={offline} onClick={() => setAsk(id)} aria-label={`Install ${labelOf(m, id)}`}>
                            Install
                          </Button>
                        )}
                        {installed && !working && newer && (
                          <Button size="xs" disabled={offline} onClick={() => a.update(id)} aria-label={`Update ${labelOf(m, id)}`}>
                            Update
                          </Button>
                        )}
                        <Button size="xs" variant="outline" onClick={() => details(id)} aria-label={`Open ${labelOf(m, id)} page`}>
                          Details
                        </Button>
                      </span>
                    }
                  />
                  {ask === id && (
                    <ConfirmBlock
                      label={`Install ${labelOf(m, id)}`}
                      text={pcInstallText(labelOf(m, id), entry?.version, p.name, entry?.testKey)}
                      confirm="Install"
                      onConfirm={() => {
                        setAsk(null);
                        a.install(id);
                      }}
                      onCancel={() => setAsk(null)}
                    />
                  )}
                  {working && <Progress m={m} id={id} fallback="Working" />}
                  <OpError m={m} id={id} a={a} />
                </div>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}

/** LOCAL-REPO-1: what the Local repos tab can do (the host's os_local_repo_* commands). */
export interface LocalRepoActions {
  list(): Promise<LocalRepo[]>;
  add(name: string): Promise<void>;
  rename(name: string, newName: string): Promise<void>;
  remove(name: string): Promise<void>;
  /** ARMORY-LOCAL-2: list a folder kept elsewhere (a checkout with catalog.json); no path = the folder picker. */
  link?(name: string, path?: string): Promise<void>;
  /** A repo changed: the catalog is read again. */
  changed(): void;
}

/** LOCAL-REPO-1: the private local repos agents publish to (an app publish command with `--repo <name>`): add, rename, remove. */
export function LocalRepos({ r }: { r: LocalRepoActions }) {
  const [repos, setRepos] = useState<LocalRepo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [editing, setEditing] = useState<{ name: string; to: string } | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const load = () => r.list().then(setRepos, (e) => setError(String(e)));
  useEffect(() => void load(), []);
  const run = (p: Promise<void>) =>
    p.then(
      () => {
        setError(null);
        r.changed();
        return load();
      },
      (e) => setError(String(e)),
    );
  return (
    <div className="flex flex-col gap-2">
      <p className="text-xs text-muted-foreground">
        Apps an agent builds and publishes on this machine (its app publish command, with <span className="font-mono">--repo &lt;name&gt;</span>). They are signed with this device&apos;s own key and install without the internet.
      </p>
      {error && <RefusalBanner text={error} onDismiss={() => setError(null)} />}
      <form
        className="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) void run(r.add(name.trim())).then(() => setName(""));
        }}
      >
        <Input aria-label="New local repo name" placeholder="New repo name, e.g. Experiments" value={name} onChange={(e) => setName(e.target.value)} />
        <Button type="submit" size="sm" disabled={!name.trim()}>
          Add repo
        </Button>
        {r.link && (
          <Button type="button" size="sm" variant="outline" disabled={!name.trim()} onClick={() => void run(r.link!(name.trim())).then(() => setName(""))} title="Name it, then pick a folder holding catalog.json (a local checkout of an apps repo)">
            Add folder…
          </Button>
        )}
      </form>
      {repos && repos.length === 0 && <EmptyState icon={<Boxes />} title="No local repos yet" hint="The first publish makes My apps." />}
      {repos?.map((repo) => (
        <div key={repo.path} className="flex flex-col gap-1" data-local-repo={repo.name}>
          {editing?.name === repo.name ? (
            <form
              className="flex gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                if (editing.to.trim()) void run(r.rename(repo.name, editing.to.trim())).then(() => setEditing(null));
              }}
            >
              <Input aria-label={`New name for ${repo.name}`} value={editing.to} onChange={(e) => setEditing({ name: repo.name, to: e.target.value })} autoFocus />
              <Button type="submit" size="sm">
                Save
              </Button>
              <Button type="button" size="sm" variant="ghost" onClick={() => setEditing(null)}>
                Cancel
              </Button>
            </form>
          ) : (
            <ListRow
              row={{ id: repo.path, title: repo.name, subtitle: repo.path }}
              icon={<Boxes className="size-5" />}
              trailing={
                repo.registered ? (
                  <Chip tone="neutral">Set in os.json</Chip>
                ) : (
                  <span className="flex items-center gap-1">
                    {repo.linked && <Chip tone="neutral">Folder</Chip>}
                    <Button size="xs" variant="outline" onClick={() => setEditing({ name: repo.name, to: repo.name })} aria-label={`Rename ${repo.name}`}>
                      Rename
                    </Button>
                    <Button size="xs" variant="ghost" onClick={() => setConfirm(repo.name)} aria-label={`Remove ${repo.name}`}>
                      Remove
                    </Button>
                  </span>
                )
              }
            />
          )}
          {confirm === repo.name && (
            <ConfirmBlock
              label={`Remove ${repo.name}`}
              text={repo.linked ? `Stop listing ${repo.name}? The folder and its files stay; apps installed from it stay installed.` : `Remove ${repo.name} and its packages? Apps installed from it stay installed.`}
              confirm="Remove"
              destructive
              onConfirm={() => {
                setConfirm(null);
                void run(r.remove(repo.name));
              }}
              onCancel={() => setConfirm(null)}
            />
          )}
        </div>
      ))}
    </div>
  );
}

/** PERSONAL-APPS-1: the apps an agent made for this person, installed after the person approved. Private to this device; "Share to
 *  Armory…" only says how sharing works (nothing is published from here). */
export function MyApps({ m, a, details }: { m: Model; a: ArmoryActions; details: (id: string) => void }) {
  const [share, setShare] = useState<string | null>(null);
  const ids = personalIds(m.installed);
  return (
    <div className="flex flex-col gap-2" data-my-apps>
      <p className="text-xs text-muted-foreground">Apps an agent made for you, installed after you said yes. They stay on this device and are never published.</p>
      {ids.length === 0 && <EmptyState icon={<Boxes />} title="No personal apps yet" hint="Ask an agent to make you an app: it shows here once you approve it." />}
      {ids.map((id) => {
        const inst = m.installed.find((x) => x.id === id)!;
        return (
          <div key={id} className="flex flex-col gap-1" data-my-app={id}>
            <ListRow
              row={{ id, title: labelOf(m, id), subtitle: `made by ${inst.personal?.agent ?? "an agent"} · ${inst.version}` }}
              icon={<AppIcon icon={iconOf(m, id)} className="size-5" />}
              trailing={
                <span className="flex items-center gap-1">
                  <StateChip m={m} id={id} />
                  <Button size="xs" onClick={() => a.open(id)} aria-label={`Open ${labelOf(m, id)}`}>
                    Open
                  </Button>
                  <Button size="xs" variant="outline" onClick={() => details(id)} aria-label={`Open ${labelOf(m, id)} page`}>
                    Details
                  </Button>
                  <Button size="xs" variant="ghost" onClick={() => setShare(share === id ? null : id)} aria-label={`Share ${labelOf(m, id)} to the Armory`}>
                    Share to Armory…
                  </Button>
                </span>
              }
            />
            {share === id && (
              <div role="status" className="flex flex-col gap-1 rounded-lg border bg-card p-3 text-xs">
                <span>{SHARE_TEXT}</span>
                <span className="select-all break-all font-mono">{SHARE_URL}</span>
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}
