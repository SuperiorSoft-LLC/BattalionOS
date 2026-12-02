// SPDX-License-Identifier: Apache-2.0
// Activity on the phone (the platform views rule's `.phone.tsx` sibling of Activity.tsx): the same log and chain check,
// one card per line instead of a table.
import { cn } from "../../vendor/kit";
import type { ServicesApi } from "../api";
import { refusalText, since, type Model } from "../store";
import { activityState, ActorIcon, auditText, ChainBanner, isBroken, OutcomeChip, ReloadButton, SideSwitch, useActivity } from "./Activity";

export function ActivityTabPhone({ m, api }: { m: Model; api: ServicesApi }) {
  const { side, setSide, load, reload, refreshing } = useActivity(m, api);
  const state = activityState(load, reload);
  return (
    <div className="flex flex-col gap-3">
      <SideSwitch m={m} side={side} setSide={setSide} right={<ReloadButton reload={reload} refreshing={refreshing} />} />
      {state ??
        (load.status === "ready" && (
          <>
            <ChainBanner log={load.data} />
            <ul className="flex flex-col gap-2" aria-label="Audit log">
              {load.data.entries.map((e) => (
                <li key={e.seq} className={cn("flex flex-col gap-1.5 rounded-lg border bg-card p-3", isBroken(load.data, e) && "border-danger/50 bg-danger/5")}>
                  <div className="flex items-center gap-2">
                    <span className="min-w-0 flex-1 text-sm font-medium">{auditText(e)}</span>
                    <OutcomeChip e={e} />
                  </div>
                  {e.refusal && <span className="text-xs text-danger">{refusalText(e.refusal)}</span>}
                  <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
                    <ActorIcon e={e} />
                    <span className="truncate">{e.actorName}</span>
                    {side === "device" && <span className="truncate">· {e.target}</span>}
                    <span className="ml-auto shrink-0">{since(e.at)}</span>
                  </div>
                  <div className="font-mono text-[10px] text-muted-foreground">
                    #{e.seq}
                    {e.planSha256 ? ` · plan ${e.planSha256.slice(0, 10)}` : ""}
                  </div>
                </li>
              ))}
            </ul>
          </>
        ))}
    </div>
  );
}
