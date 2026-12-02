// SPDX-License-Identifier: Apache-2.0
// The phone layout (the platform views rule's `.phone.tsx` sibling of Shell.tsx): the targets as chips at the top, one list
// at a time with a bottom bar (Installed / Catalog), and the service page full screen with Back. Same model, same actions.
import { Boxes, LayoutGrid, Package } from "lucide-react";
import { Button, cn, EmptyState } from "../vendor/kit";
import { currentTarget, updatesCount, type MainTab } from "./store";
import { Unreachable, type ShellProps } from "./Shell";
import { CatalogList, InstalledList, Skeleton } from "./ui/Lists";
import { ServicePage } from "./ui/ServicePage";
import { TargetChips, TargetSummary } from "./ui/Targets";

const NAV: { id: MainTab; label: string; icon: typeof Boxes }[] = [
  { id: "installed", label: "Installed", icon: LayoutGrid },
  { id: "catalog", label: "Catalog", icon: Package },
];

export function ShellPhone({ m, a, api, banners }: ShellProps) {
  const t = currentTarget(m);
  const updates = updatesCount(m);
  if (m.service && t?.reachable)
    return (
      <div className="flex h-dvh flex-col bg-background text-foreground">
        {banners}
        <ServicePage m={m} a={a} api={api} phone />
      </div>
    );
  return (
    <div className="flex h-dvh flex-col bg-background text-foreground">
      <header className="border-b bg-panel pt-3">
        <div className="flex items-center gap-2 px-4 pb-2">
          <Boxes className="size-4 text-primary" />
          <span className="text-sm font-semibold tracking-tight">Services</span>
        </div>
        <TargetChips m={m} a={a} />
      </header>
      {banners}
      <main className="min-h-0 flex-1 overflow-y-auto px-3 py-3">
        {m.targets.status === "loading" ? (
          <Skeleton />
        ) : m.targets.status === "error" ? (
          <EmptyState icon={<Boxes className="size-6" />} title="Services could not start" hint={m.targets.error} action={<Button size="sm" variant="outline" onClick={a.reload}>Try again</Button>} />
        ) : !t ? null : !t.reachable ? (
          <Unreachable m={m} a={a} />
        ) : (
          <div className="flex flex-col gap-3">
            <TargetSummary m={m} compact />
            {m.tab === "installed" ? <InstalledList m={m} a={a} compact /> : <CatalogList m={m} a={a} />}
          </div>
        )}
      </main>
      {t?.reachable && (
        <nav aria-label="Sections" className="grid grid-cols-2 border-t bg-panel pb-[env(safe-area-inset-bottom)]">
          {NAV.map(({ id, label, icon: Icon }) => (
            <button
              key={id}
              type="button"
              aria-current={m.tab === id ? "page" : undefined}
              onClick={() => a.tab(id)}
              className={cn("relative flex h-14 flex-col items-center justify-center gap-0.5 text-[11px]", m.tab === id ? "text-foreground" : "text-muted-foreground")}
            >
              {m.tab === id && <span aria-hidden className="absolute inset-x-8 top-0 h-0.5 rounded-full bg-primary" />}
              <Icon className="size-5" />
              <span>
                {label}
                {id === "installed" && updates > 0 && <span className="ml-1 rounded-full bg-warn/15 px-1 text-[10px] text-warn">{updates}</span>}
              </span>
            </button>
          ))}
        </nav>
      )}
    </div>
  );
}
