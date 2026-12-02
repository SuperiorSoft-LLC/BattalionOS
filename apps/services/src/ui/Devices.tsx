// SPDX-License-Identifier: Apache-2.0
// Devices (CLOUD-MANAGER.md 4.3 roles, 4.4 device set, 8.1): the devices a server's manager accepts signed commands from,
// with their role (admin / member), key fingerprint, who added them, and the set's version and hash (so a change nobody
// made is visible). An admin adds a device (one this PC already knows from phone pairing, picked by name; or another, by
// its short key code), changes a role, or revokes one; each is a signed command through the plan sheet. A member sees the
// list and why the buttons are off. The phone sibling (Devices.phone.tsx) draws the same set as cards.
import { Laptop, Monitor, Plus, ShieldCheck, Smartphone, Users } from "lucide-react";
import { useEffect, useId, useState, type ReactNode } from "react";
import { AppDialog, Button, Chip, cn, EmptyState, Field, Input, RefusalBanner } from "../../vendor/kit";
import { errText, type ServicesApi } from "../api";
import { currentTarget, DEVICE_CODE, formatPairCode, refusalText, since, type Load, type Model } from "../store";
import type { Device, DeviceKind, DeviceRole, DeviceSet, KnownDevice } from "../types";
import type { Actions } from "../useServices";
import { LoadError, Skeleton } from "./Lists";
import { useTargetLoad } from "./useTargetLoad";

export function useDevices(m: Model, api: ServicesApi): { load: Load<DeviceSet>; reload: () => void; refreshing: boolean } {
  const target = m.target!;
  return useTargetLoad(() => api.devices(target), target, m.rev);
}

export function KindIcon({ kind, className }: { kind: DeviceKind; className?: string }) {
  const cls = cn("size-4 shrink-0", className);
  return kind === "phone" ? <Smartphone className={cls} /> : kind === "laptop" ? <Laptop className={cls} /> : <Monitor className={cls} />;
}

export const RoleChip = ({ role }: { role: DeviceRole }) => <Chip tone={role === "admin" ? "amber" : "neutral"}>{role === "admin" ? "Admin" : "Member"}</Chip>;

/** What this device may do with the set: only an admin changes it (section 4.3). */
export function canChange(set: DeviceSet): boolean {
  return set.devices.find((d) => d.id === set.me)?.role === "admin";
}

/** The set's header: version, hash, and "Add device". */
export function SetHeader({ set, onAdd, compact }: { set: DeviceSet; onAdd: () => void; compact?: boolean }) {
  const admin = canChange(set);
  return (
    <div className={cn("flex gap-2", compact ? "flex-col" : "items-center")}>
      <div className="min-w-0 flex-1 text-xs text-muted-foreground">
        <span>
          Device set version {set.version} · {set.devices.length} device{set.devices.length === 1 ? "" : "s"}
        </span>
        <span className="block truncate font-mono text-[10px]" title={set.setHash}>
          set hash {set.setHash.slice(0, 16)}…
        </span>
      </div>
      <Button size="sm" onClick={onAdd} disabled={!admin} title={admin ? undefined : "Only an admin can add devices."} className={cn(compact && "self-start")}>
        <Plus /> Add device…
      </Button>
    </div>
  );
}

export function MemberNote({ set }: { set: DeviceSet }) {
  if (canChange(set)) return null;
  return <p className="rounded-lg border bg-raised/40 px-3 py-2 text-xs text-muted-foreground">This device is a member here: it can install, update and adopt, but only an admin can add, revoke or change devices.</p>;
}

/** The row's actions: change the role, revoke. The plan sheet refuses the last admin; here it is said up front. */
export function DeviceActions({ d, set, m, a }: { d: Device; set: DeviceSet; m: Model; a: Actions }) {
  const admin = canChange(set);
  const lastAdmin = d.role === "admin" && set.devices.filter((x) => x.role === "admin").length <= 1;
  const why = !admin ? "Only an admin can change devices." : lastAdmin ? "The last admin cannot be demoted or revoked." : undefined;
  return (
    <div className="flex flex-wrap gap-1.5">
      <Button size="xs" variant="outline" disabled={Boolean(why)} title={why} onClick={() => a.plan({ op: "devices.role", target: m.target!, service: d.id, role: d.role === "admin" ? "member" : "admin" })}>
        {d.role === "admin" ? "Make member…" : "Make admin…"}
      </Button>
      <Button size="xs" variant="outline" className="text-danger" disabled={Boolean(why)} title={why} onClick={() => a.plan({ op: "devices.remove", target: m.target!, service: d.id })}>
        Revoke…
      </Button>
    </div>
  );
}

const ROLES: { id: DeviceRole; label: string; hint: string }[] = [
  { id: "member", label: "Member", hint: "Install, update, roll back, remove, configure, restore, adopt." },
  { id: "admin", label: "Admin", hint: "Everything, including adding and revoking devices." },
];

/**
 * "Add device": pick a device this PC already knows (nothing to type), or one it does not know by the short code that
 * device shows; then a role (Member by default). Continue opens the plan sheet for the signed `devices.add`.
 */
export function AddDeviceDialog({ open, onClose, set, m, a, api }: { open: boolean; onClose: () => void; set: DeviceSet; m: Model; a: Actions; api: ServicesApi }) {
  const id = useId();
  const [known, setKnown] = useState<Load<KnownDevice[]>>({ status: "loading" });
  const [pick, setPick] = useState<string>("");
  const [code, setCode] = useState("");
  const [codeName, setCodeName] = useState("");
  const [role, setRole] = useState<DeviceRole>("member");
  // Each opening starts clean and reads the devices this PC knows (those already in the set are left out).
  const inSet = set.devices.map((d) => d.id).join(",");
  useEffect(() => {
    if (!open) return;
    let live = true;
    setPick("");
    setCode("");
    setCodeName("");
    setRole("member");
    setKnown({ status: "loading" });
    api.devicesKnown().then(
      (data) => {
        if (!live) return;
        const fresh = data.filter((k) => !inSet.split(",").includes(k.id));
        setKnown({ status: "ready", data: fresh });
        setPick(fresh[0]?.id ?? "code");
      },
      (e) => live && (setKnown({ status: "error", error: refusalText(errText(e)) }), setPick("code")),
    );
    return () => {
      live = false;
    };
  }, [open, api, inSet]);
  const t = currentTarget(m);
  const k = known.status === "ready" ? known.data.find((x) => x.id === pick) : undefined;
  const byCode = pick === "code";
  const ready = k || (byCode && DEVICE_CODE.test(code));
  const go = () => {
    if (!ready) return;
    const device = k ? { id: k.id, name: k.name, kind: k.kind, role, key: k.key } : { id: `dev-${code.toLowerCase()}`, name: codeName.trim() || `Device ${code.slice(0, 4)}`, kind: "phone" as const, role, code };
    onClose();
    a.plan({ op: "devices.add", target: m.target!, service: device.id, device });
  };
  const option = (value: string, children: ReactNode) => (
    <label className={cn("flex cursor-pointer items-center gap-3 rounded-lg border p-3 text-sm has-[:focus-visible]:ring-3 has-[:focus-visible]:ring-ring/50", pick === value ? "border-primary/60 bg-primary/5" : "hover:bg-raised/40")}>
      <input type="radio" name={`${id}-src`} value={value} checked={pick === value} onChange={() => setPick(value)} className="sr-only" />
      {children}
    </label>
  );
  return (
    <AppDialog
      open={open}
      onOpenChange={(o) => !o && onClose()}
      title="Add a device"
      description={`It may sign commands for ${t?.label ?? "this server"} once you, an admin, approve it.`}
      footer={
        <div className="flex w-full justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button onClick={go} disabled={!ready}>
            Continue…
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-4">
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">Which device</legend>
          {known.status === "loading" && <div className="h-14 animate-pulse rounded-lg bg-raised/60" aria-busy="true" />}
          {known.status === "error" && <RefusalBanner text={`Devices paired with this PC could not be read: ${known.error}`} onDismiss={() => setKnown({ status: "ready", data: [] })} />}
          {known.status === "ready" &&
            known.data.map((d) =>
              option(
                d.id,
                <>
                  <KindIcon kind={d.kind} className="text-muted-foreground" />
                  <span className="min-w-0 flex-1">
                    <span className="block font-medium">{d.name}</span>
                    <span className="block truncate font-mono text-[11px] text-muted-foreground">{d.fingerprint}</span>
                  </span>
                  <Chip tone="blue">Paired with this PC</Chip>
                </>,
              ),
            )}
          {option(
            "code",
            <>
              <Plus className="size-4 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1">
                <span className="block font-medium">Another device, by its code</span>
                <span className="block text-[11px] text-muted-foreground">The device shows a 12-symbol code of its key under Services → This device.</span>
              </span>
            </>,
          )}
          {byCode && (
            <div className="grid gap-3 pl-1 sm:grid-cols-2">
              <Field id={`${id}-code`} label="Its code">
                <Input id={`${id}-code`} autoFocus spellCheck={false} autoComplete="off" className="font-mono tracking-wider uppercase" placeholder="XXXX-XXXX-XXXX" value={code} onChange={(e) => setCode(formatPairCode(e.target.value, 12))} onKeyDown={(e) => e.key === "Enter" && go()} />
              </Field>
              <Field id={`${id}-cname`} label="Name (optional)">
                <Input id={`${id}-cname`} autoComplete="off" placeholder={code ? `Device ${code.slice(0, 4)}` : "Work laptop"} value={codeName} onChange={(e) => setCodeName(e.target.value)} />
              </Field>
            </div>
          )}
        </fieldset>
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">Role</legend>
          <div role="radiogroup" className="grid gap-2 sm:grid-cols-2">
            {ROLES.map((r) => (
              <button key={r.id} type="button" role="radio" aria-checked={role === r.id} onClick={() => setRole(r.id)} className={cn("flex flex-col gap-0.5 rounded-lg border p-3 text-left focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none", role === r.id ? "border-primary/60 bg-primary/5" : "hover:bg-raised/40")}>
                <span className="text-sm font-medium">{r.label}</span>
                <span className="text-[11px] text-muted-foreground">{r.hint}</span>
              </button>
            ))}
          </div>
        </fieldset>
      </div>
    </AppDialog>
  );
}

export function devicesState(load: Load<DeviceSet>, reload: () => void): ReactNode | null {
  if (load.status === "loading") return <Skeleton rows={3} />;
  if (load.status === "error") return <LoadError text={load.error} retry={reload} />;
  if (!load.data.devices.length) return <EmptyState icon={<Users className="size-6" />} title="No devices" hint="This manager has no device set. Recover it from a shell on the server." />;
  return null;
}

export function DevicesTab({ m, a, api }: { m: Model; a: Actions; api: ServicesApi }) {
  const { load, reload } = useDevices(m, api);
  const [adding, setAdding] = useState(false);
  const state = devicesState(load, reload);
  if (state || load.status !== "ready") return <>{state}</>;
  const set = load.data;
  return (
    <div className="flex flex-col gap-3">
      <SetHeader set={set} onAdd={() => setAdding(true)} />
      <MemberNote set={set} />
      <ul className="flex flex-col rounded-lg border bg-card" aria-label="Devices">
        {set.devices.map((d) => (
          <li key={d.id} className="flex items-center gap-3 border-b px-3 py-2.5 last:border-b-0">
            <span className="grid size-8 shrink-0 place-items-center rounded-md border bg-raised text-muted-foreground">
              <KindIcon kind={d.kind} />
            </span>
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <span className="font-medium">{d.name}</span>
                <RoleChip role={d.role} />
                {d.id === set.me && (
                  <Chip tone="blue">
                    <ShieldCheck className="size-3" /> This device
                  </Chip>
                )}
              </div>
              <div className="truncate font-mono text-[11px] text-muted-foreground" title={d.fingerprint}>
                {d.fingerprint}
              </div>
              <div className="text-[11px] text-muted-foreground">
                Added {since(d.addedAt)} by {d.addedBy}
                {d.lastSeen ? ` · last seen ${since(d.lastSeen)}` : ""}
              </div>
            </div>
            <DeviceActions d={d} set={set} m={m} a={a} />
          </li>
        ))}
      </ul>
      <AddDeviceDialog open={adding} onClose={() => setAdding(false)} set={set} m={m} a={a} api={api} />
    </div>
  );
}
