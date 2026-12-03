// SPDX-License-Identifier: Apache-2.0
// The desktop layout: targets on the left (This PC, servers, "Add server"), the selected target on the right (its summary
// and tabs: Installed, Catalog, Adopt, Activity and, on a server, Devices), or the open service page. The phone layout is the sibling Shell.phone.tsx (the platform views rule); both read the same model.
import { Boxes, MonitorX, Play, RefreshCw } from "lucide-react";
import type { ReactNode } from "react";
import { Button, EmptyState, Tabs, TabsContent, TabsList, TabsTrigger } from "../vendor/kit";
import type { ServicesApi } from "./api";
import { currentTarget, installedList, TAB_LABEL, tabsOf, updatesCount, type MainTab, type Model } from "./store";
import { ActivityTab } from "./ui/Activity";
import { AdoptTab } from "./ui/Adopt";
import { DevicesTab } from "./ui/Devices";
import { CatalogList, InstalledList, Skeleton } from "./ui/Lists";
import { ServerActions } from "./ui/ServerActions";
import { ServicePage } from "./ui/ServicePage";
import { TargetList, TargetSummary } from "./ui/Targets";
import type { Actions } from "./useServices";

export interface ShellProps {
  m: Model;
  a: Actions;
  api: ServicesApi;
  /** Banners above the content (preview notice, the last notice). */
  banners?: ReactNode;
}

/** The selected target cannot be used: say why and how to fix it. */
export function Unreachable({ m, a }: Pick<ShellProps, "m" | "a">) {
  const t = currentTarget(m);
  return (
    <EmptyState
      icon={<MonitorX className="size-7" />}
      title={t?.reason ?? "This target cannot be reached"}
      hint={
        t?.kind === "local"
          ? "Start Docker Desktop, then try again. Your services keep running on their own while BattalionOS is closed."
          : `Check that ${t?.server?.host ?? "the server"} is on and that SSH answers on port ${t?.server?.port ?? 22}. Its services keep running while it cannot be reached from here.`
      }
      action={
        <div className="flex gap-2">
          {t?.kind === "ssh" && <ServerActions t={t} a={a} removeOnly />}
          {t?.kind === "local" && t.docker?.canStart && (
            <Button size="sm" onClick={a.dockerStart}>
              <Play /> Start Docker Desktop
            </Button>
          )}
          <Button size="sm" variant="outline" onClick={a.reload}>
            <RefreshCw /> Try again
          </Button>
        </div>
      }
    />
  );
}

export function Shell({ m, a, api, banners }: ShellProps) {
  const t = currentTarget(m);
  const updates = updatesCount(m);
  return (
    <div className="grid h-screen grid-cols-[15.5rem_1fr] bg-background text-foreground">
      <aside className="flex min-h-0 flex-col border-r bg-panel">
        <div className="flex items-center gap-2 px-4 pt-4 pb-2">
          <Boxes className="size-4 text-primary" />
          <span className="text-sm font-semibold tracking-tight">Services</span>
        </div>
        <TargetList m={m} a={a} />
        <p className="mt-auto px-4 pb-4 text-[11px] leading-relaxed text-muted-foreground">Servers connect over SSH with this device's own key. Nothing opens a new port.</p>
      </aside>
      <main className="flex min-h-0 min-w-0 flex-col">
        {banners}
        {m.targets.status === "loading" ? (
          <div className="p-6">
            <Skeleton />
          </div>
        ) : m.targets.status === "error" ? (
          <div className="p-6">
            <EmptyState icon={<MonitorX className="size-7" />} title="Services could not start" hint={m.targets.error} action={<Button size="sm" variant="outline" onClick={a.reload}>Try again</Button>} />
          </div>
        ) : !t ? null : !t.reachable ? (
          <div className="p-6">
            <Unreachable m={m} a={a} />
          </div>
        ) : m.service ? (
          <ServicePage m={m} a={a} api={api} />
        ) : (
          <Tabs value={m.tab} onValueChange={(v) => a.tab(v as MainTab)} className="flex min-h-0 flex-1 flex-col gap-0">
            <div className="flex flex-col gap-3 border-b px-6 pt-5">
              <div className="flex flex-col gap-3 sm:flex-row sm:items-start">
                <div className="min-w-0 flex-1">
                  <TargetSummary m={m} />
                </div>
                <ServerActions t={t} a={a} />
              </div>
              <TabsList variant="line" className="h-10">
                {tabsOf(t).map((id) => (
                  <TabsTrigger key={id} value={id} className="px-2.5">
                    {TAB_LABEL[id]}
                    {id === "installed" && m.installed.status === "ready" && <span className="font-mono text-[11px] text-muted-foreground">{installedList(m).length}</span>}
                    {id === "installed" && updates > 0 && <span className="rounded-full bg-warn/15 px-1.5 text-[10px] text-warn">{updates} update{updates === 1 ? "" : "s"}</span>}
                  </TabsTrigger>
                ))}
              </TabsList>
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto px-6 py-4">
              <div className="mx-auto max-w-4xl">
                <TabsContent value="installed">
                  <InstalledList m={m} a={a} />
                </TabsContent>
                <TabsContent value="catalog">
                  <CatalogList m={m} a={a} />
                </TabsContent>
                <TabsContent value="adopt">{m.tab === "adopt" && <AdoptTab m={m} a={a} api={api} />}</TabsContent>
                <TabsContent value="activity">{m.tab === "activity" && <ActivityTab m={m} api={api} />}</TabsContent>
                {t.kind === "ssh" && <TabsContent value="devices">{m.tab === "devices" && <DevicesTab m={m} a={a} api={api} />}</TabsContent>}
              </div>
            </div>
          </Tabs>
        )}
      </main>
    </div>
  );
}
