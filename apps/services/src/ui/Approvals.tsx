// SPDX-License-Identifier: Apache-2.0
// CM-UI4: the explicit approvals an update needs (CM-SEC4 M2, M3), on the plan sheet. The engine refuses an update to an
// older version (`downgrade`) and one whose image signing key was removed or replaced (`image-key-changed`) unless the
// request says so; ticking a box plans the update again with `downgrade: true` / `acceptKeyChange: true`, so the plan the
// person allows (and its hash) covers exactly what they approved. Unticking plans again without it.
import { ShieldAlert, TriangleAlert } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "../../vendor/kit";
import { approvalsOf, type Sheet } from "../store";
import type { PlanRequest, PlanWarning } from "../types";

/** The SEC4 warnings by code: a headline above the engine's sentence. */
export const SEC4_TITLE: Record<string, string> = {
  downgrade: "Downgrade",
  "signature-removed": "Signature removed",
  "key-changed": "Signing key changed",
};

/** One plan warning; the SEC4 ones carry their headline and a shield. */
export function WarningText({ w }: { w: PlanWarning }) {
  const title = w.code ? SEC4_TITLE[w.code] : undefined;
  return title ? (
    <span>
      <span className="block font-semibold">{title}</span>
      <span className="block">{w.text}</span>
    </span>
  ) : (
    <span>{w.text}</span>
  );
}

function Approval({ id, checked, disabled, onChange, icon, title, children }: { id: string; checked: boolean; disabled: boolean; onChange: (v: boolean) => void; icon: ReactNode; title: string; children: ReactNode }) {
  return (
    <label htmlFor={id} className={cn("flex cursor-pointer items-start gap-2.5 rounded-md p-1.5", disabled && "cursor-default opacity-70")}>
      <input id={id} type="checkbox" className="mt-1 size-4 shrink-0 accent-[var(--color-warn)]" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      <span className="min-w-0">
        <span className="flex items-center gap-1.5 font-medium [&_svg]:size-4 [&_svg]:text-warn">
          {icon}
          {title}
        </span>
        <span className="block text-xs text-muted-foreground">{children}</span>
      </span>
    </label>
  );
}

/** The approval boxes the sheet's update needs, or nothing. */
export function Sec4Approvals({ sheet, onApprove }: { sheet: Sheet | null; onApprove: (patch: Pick<PlanRequest, "downgrade" | "acceptKeyChange">) => void }) {
  const need = approvalsOf(sheet);
  if (!sheet || (!need.downgrade && !need.keyChange)) return null;
  const busy = sheet.status === "planning" || sheet.status === "applying";
  return (
    <section aria-label="Approvals" className="flex flex-col gap-1 rounded-lg border border-warn/50 bg-warn/5 p-2 text-sm">
      {need.downgrade && (
        <Approval id="approve-downgrade" checked={Boolean(sheet.req.downgrade)} disabled={busy} onChange={(v) => onApprove({ downgrade: v })} icon={<TriangleAlert />} title="Downgrade">
          Go back to an older version than the one installed. Only do this on purpose: an older version may not read data a newer one wrote.
        </Approval>
      )}
      {need.keyChange && (
        <Approval id="approve-key-change" checked={Boolean(sheet.req.acceptKeyChange)} disabled={busy} onChange={(v) => onApprove({ acceptKeyChange: v })} icon={<ShieldAlert />} title="Accept key change">
          This version's image is not signed with the key the installed one was signed with, or not signed at all. Accept only if the publisher told you the key changed.
        </Approval>
      )}
    </section>
  );
}
