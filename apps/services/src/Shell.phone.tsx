// SPDX-License-Identifier: Apache-2.0
// The phone layout (the platform views rule's `.phone.tsx` sibling of Shell.tsx): the targets as chips at the top (with
// "+ Server"), one section at a time with a bottom bar (Installed / Catalog / Adopt / Activity, and Devices on a server),
// and the service page full screen with Back. Same model, same actions; Activity and Devices use their phone siblings.
import { Boxes, Container, LayoutGrid, Package, ScrollText, Users } from "lucide-react";
import { Button, cn, EmptyState } from "../vendor/kit";
import { currentTarget, TAB_LABEL, tabsOf, updatesCount, type MainTab } from "./store";
import { Unreachable, type ShellProps } from "./Shell";
import { ActivityTabPhone } from "./ui/Activity.phone";
import { AdoptTab } from "./ui/Adopt";
import { DevicesTabPhone } from "./ui/Devices.phone";
import { CatalogList, InstalledList, Skeleton } from "./ui/Lists";
import { ServerActions } from "./ui/ServerActions";
import { ServicePage } from "./ui/ServicePage";
import { TargetChips, TargetSummary } from "./ui/Targets";

const NAV_ICON: Record<MainTab, typeof Boxes> = { installed: LayoutGrid, catalog: Package, adopt: Container, activity: ScrollText, devices: Users };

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
            <ServerActions t={t} a={a} compact />
            {m.tab === "installed" && <InstalledList m={m} a={a} compact />}
            {m.tab === "catalog" && <CatalogList m={m} a={a} />}
            {m.tab === "adopt" && <AdoptTab m={m} a={a} api={api} compact />}
            {m.tab === "activity" && <ActivityTabPhone m={m} api={api} />}
            {m.tab === "devices" && t.kind === "ssh" && <DevicesTabPhone m={m} a={a} api={api} />}
          </div>
        )}
      </main>
      {t?.reachable && (
        <nav aria-label="Sections" className="grid auto-cols-fr grid-flow-col border-t bg-panel pb-[env(safe-area-inset-bottom)]">
          {tabsOf(t).map((id) => ({ id, label: TAB_LABEL[id], icon: NAV_ICON[id] })).map(({ id, label, icon: Icon }) => (
            <button
              key={id}
              type="button"
              aria-current={m.tab === id ? "page" : undefined}
              onClick={() => a.tab(id)}
              className={cn("relative flex h-14 flex-col items-center justify-center gap-0.5 text-[11px]", m.tab === id ? "text-foreground" : "text-muted-foreground")}
            >
              {m.tab === id && <span aria-hidden className="absolute inset-x-4 top-0 h-0.5 rounded-full bg-primary" />}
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
