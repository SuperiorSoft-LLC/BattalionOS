// SPDX-License-Identifier: Apache-2.0
// Devices on the phone (the platform views rule's `.phone.tsx` sibling of Devices.tsx): the same set, roles and actions,
// one card per device with the actions under it.
import { ShieldCheck } from "lucide-react";
import { useState } from "react";
import { Chip } from "../../vendor/kit";
import type { ServicesApi } from "../api";
import { since, type Model } from "../store";
import type { Actions } from "../useServices";
import { AddDeviceDialog, DeviceActions, devicesState, KindIcon, MemberNote, RoleChip, SetHeader, useDevices } from "./Devices";

export function DevicesTabPhone({ m, a, api }: { m: Model; a: Actions; api: ServicesApi }) {
  const { load, reload } = useDevices(m, api);
  const [adding, setAdding] = useState(false);
  const state = devicesState(load, reload);
  if (state || load.status !== "ready") return <>{state}</>;
  const set = load.data;
  return (
    <div className="flex flex-col gap-3">
      <SetHeader set={set} onAdd={() => setAdding(true)} compact />
      <MemberNote set={set} />
      <ul className="flex flex-col gap-2" aria-label="Devices">
        {set.devices.map((d) => (
          <li key={d.id} className="flex flex-col gap-2 rounded-lg border bg-card p-3">
            <div className="flex items-center gap-2">
              <KindIcon kind={d.kind} className="text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate font-medium">{d.name}</span>
              <RoleChip role={d.role} />
            </div>
            {d.id === set.me && (
              <Chip tone="blue" className="self-start">
                <ShieldCheck className="size-3" /> This device
              </Chip>
            )}
            <div className="font-mono text-[10px] break-all text-muted-foreground">{d.fingerprint}</div>
            <div className="text-[11px] text-muted-foreground">
              Added {since(d.addedAt)} by {d.addedBy}
            </div>
            <DeviceActions d={d} set={set} m={m} a={a} />
          </li>
        ))}
      </ul>
      <AddDeviceDialog open={adding} onClose={() => setAdding(false)} set={set} m={m} a={a} api={api} />
    </div>
  );
}
