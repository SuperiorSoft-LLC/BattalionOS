// SPDX-License-Identifier: Apache-2.0
// The service page: a header (name, version, health, address, the running action) and five tabs: Overview (status, image,
// restart / stop, remove), Logs, Updates (update and roll back), Backups and Settings. Every write here opens the plan sheet.
import { ArrowLeft, ExternalLink } from "lucide-react";
import { Button, ProgressLine, RefusalBanner, Tabs, TabsContent, TabsList, TabsTrigger } from "../../vendor/kit";
import type { ServicesApi } from "../api";
import { catalogOf, installedOf, nameOf, type Model, type ServiceTab } from "../store";
import type { Actions } from "../useServices";
import { HealthChip } from "./Health";
import { BackupsPanel } from "./panels/Backups";
import { LogsPanel } from "./panels/Logs";
import { OverviewPanel } from "./panels/Overview";
import { SettingsPanel } from "./panels/Settings";
import { UpdatesPanel } from "./panels/Updates";
import { outcomeText } from "./ServiceCard";
import { ServiceIcon } from "./ServiceIcon";

const TABS: { id: ServiceTab; label: string }[] = [
  { id: "overview", label: "Overview" },
  { id: "logs", label: "Logs" },
  { id: "updates", label: "Updates" },
  { id: "backups", label: "Backups" },
  { id: "settings", label: "Settings" },
];

export function ServicePage({ m, a, api, phone }: { m: Model; a: Actions; api: ServicesApi; phone?: boolean }) {
  const s = m.service ? installedOf(m, m.service) : undefined;
  if (!s || !m.target) return null;
  const running = m.running[s.id];
  const outcome = m.outcome[s.id];
  const o = outcome && outcomeText(outcome, s.name);
  const entry = catalogOf(m, s.id);
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex flex-col gap-3 border-b px-4 pt-3 pb-3">
        <Button variant="ghost" size="sm" className="-ml-2 self-start" onClick={a.closeService}>
          <ArrowLeft /> {phone ? "Back" : "Installed"}
        </Button>
        <div className="flex items-start gap-3">
          <ServiceIcon id={s.id} name={s.name} size="lg" />
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <h1 className="text-lg font-semibold tracking-tight">{s.name}</h1>
              <span className="font-mono text-xs text-muted-foreground">{s.version}</span>
              <HealthChip s={s} running={running} />
            </div>
            <div className="truncate text-xs text-muted-foreground">{s.publisher ?? entry?.publisher}</div>
          </div>
          {s.url && !phone && (
            <Button size="sm" variant="outline" asChild>
              <a href={s.url} target="_blank" rel="noreferrer">
                Open <ExternalLink />
              </a>
            </Button>
          )}
        </div>
        {running && (
          <div className="flex flex-col gap-1" aria-live="polite">
            <ProgressLine value={running.percent} />
            <span className="text-xs text-muted-foreground">{running.text}</span>
          </div>
        )}
        {o && (
          <div className="-mb-3">
            <RefusalBanner text={o.text} tone={o.tone} onDismiss={() => a.dismissOutcome(s.id)} />
          </div>
        )}
      </div>
      <Tabs value={m.serviceTab} onValueChange={(v) => a.serviceTab(v as ServiceTab)} className="flex min-h-0 flex-1 flex-col gap-0">
        <div className="overflow-x-auto border-b px-3">
          <TabsList variant="line" className="h-10">
            {TABS.map((t) => (
              <TabsTrigger key={t.id} value={t.id} className="px-2.5">
                {t.label}
                {t.id === "updates" && s.available && <span aria-label="update available" className="size-1.5 rounded-full bg-warn" />}
              </TabsTrigger>
            ))}
          </TabsList>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-4">
          <TabsContent value="overview">
            <OverviewPanel s={s} m={m} a={a} nameOf={(id) => nameOf(m, id)} />
          </TabsContent>
          <TabsContent value="logs">
            <LogsPanel api={api} target={m.target} s={s} />
          </TabsContent>
          <TabsContent value="updates">
            <UpdatesPanel s={s} entry={entry} m={m} a={a} />
          </TabsContent>
          <TabsContent value="backups">
            <BackupsPanel api={api} target={m.target} s={s} m={m} a={a} />
          </TabsContent>
          <TabsContent value="settings">
            <SettingsPanel s={s} m={m} a={a} />
          </TabsContent>
        </div>
      </Tabs>
    </div>
  );
}
