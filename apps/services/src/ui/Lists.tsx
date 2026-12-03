// SPDX-License-Identifier: Apache-2.0
// The two lists of a target: Installed (a card per service) and Catalog (what can be installed, from the catalog sources).
// Each draws its loading, empty and error states on purpose, not only the happy path.
import { Boxes, FileJson, Package, RefreshCw, TriangleAlert } from "lucide-react";
import { Button, Chip, EmptyState, ProgressLine } from "../../vendor/kit";
import { catalogStateOf, installedList, nameOf, type Model } from "../store";
import type { CatalogEntry } from "../types";
import type { Actions } from "../useServices";
import { ServiceCard } from "./ServiceCard";
import { ServiceIcon } from "./ServiceIcon";

export function Skeleton({ rows = 3 }: { rows?: number }) {
  return (
    <div className="flex flex-col gap-2" aria-busy="true" aria-label="Loading">
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="flex items-center gap-3 rounded-lg border bg-card p-3">
          <div className="size-9 animate-pulse rounded-md bg-raised" />
          <div className="flex flex-1 flex-col gap-2">
            <div className="h-3 w-1/3 animate-pulse rounded bg-raised" />
            <div className="h-2.5 w-1/2 animate-pulse rounded bg-raised/70" />
          </div>
        </div>
      ))}
    </div>
  );
}

export function LoadError({ text, retry }: { text: string; retry: () => void }) {
  return (
    <EmptyState
      icon={<TriangleAlert className="size-6 text-danger" />}
      title="Could not read this target"
      hint={text}
      action={
        <Button size="sm" variant="outline" onClick={retry}>
          <RefreshCw /> Try again
        </Button>
      }
    />
  );
}

export function InstalledList({ m, a, compact }: { m: Model; a: Actions; compact?: boolean }) {
  if (m.installed.status === "loading") return <Skeleton />;
  if (m.installed.status === "error") return <LoadError text={m.installed.error} retry={a.reload} />;
  const list = installedList(m);
  // Something the person started that is not in the list yet (an install) shows as its own row.
  const pending = Object.values(m.running).filter((p) => !list.some((s) => s.id === p.service));
  if (!list.length && !pending.length)
    return (
      <EmptyState
        icon={<Boxes className="size-6" />}
        title="Nothing installed yet"
        hint="Pick a service from the catalog. You see exactly what will change before anything runs."
        action={
          <Button size="sm" onClick={() => a.tab("catalog")}>
            Browse the catalog
          </Button>
        }
      />
    );
  return (
    <div className="flex flex-col gap-2" aria-label="Installed services">
      {pending.map((p) => (
        <div key={p.service} className="flex items-center gap-3 rounded-lg border border-dashed bg-card p-3" aria-live="polite">
          <ServiceIcon id={p.service} name={nameOf(m, p.service)} />
          <div className="min-w-0 flex-1">
            <div className="font-medium">{nameOf(m, p.service)}</div>
            <div className="text-xs text-muted-foreground">{p.text}</div>
            <ProgressLine value={p.percent} className="mt-2" />
          </div>
        </div>
      ))}
      {list.map((s) => (
        <ServiceCard
          key={s.id}
          s={s}
          compact={compact}
          nameOf={(id) => nameOf(m, id)}
          running={m.running[s.id]}
          outcome={m.outcome[s.id]}
          onOpen={() => a.openService(s.id)}
          onDismiss={() => a.dismissOutcome(s.id)}
        />
      ))}
    </div>
  );
}

function CatalogCard({ m, e, a }: { m: Model; e: CatalogEntry; a: Actions }) {
  const st = catalogStateOf(m, e.id);
  const latest = e.versions[0]!;
  const outcome = m.outcome[e.id];
  return (
    <div className="flex flex-col gap-3 rounded-lg border bg-card p-3">
      <div className="flex items-start gap-3">
        <ServiceIcon id={e.id} name={e.name} />
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="font-medium">{e.name}</span>
            <span className="font-mono text-xs text-muted-foreground">{latest.version}</span>
            {!latest.image.signedBy && <Chip tone="amber">Not signed</Chip>}
          </div>
          <div className="text-xs text-muted-foreground">{e.publisher}</div>
        </div>
      </div>
      <p className="line-clamp-2 text-sm text-muted-foreground">{e.summary}</p>
      {e.depends.length > 0 && <div className="text-xs text-muted-foreground">Needs {e.depends.map((d) => nameOf(m, d)).join(", ")}</div>}
      <div className="mt-auto flex items-center gap-2">
        {st.kind === "install" && (
          <Button size="sm" onClick={() => a.plan({ op: "install", target: m.target!, service: e.id })}>
            Install…
          </Button>
        )}
        {st.kind === "installed" && (
          <>
            <Chip tone="green">Installed {st.version}</Chip>
            {st.update ? (
              <Button size="sm" variant="outline" onClick={() => a.plan({ op: "update", target: m.target!, service: e.id })}>
                Update to {st.update}…
              </Button>
            ) : (
              <Button size="sm" variant="ghost" onClick={() => a.openService(e.id)}>
                Open
              </Button>
            )}
          </>
        )}
        {st.kind === "working" && (
          <div className="flex w-full flex-col gap-1" aria-live="polite">
            <ProgressLine value={m.running[e.id]?.percent ?? null} />
            <span className="text-xs text-muted-foreground">{st.text}</span>
          </div>
        )}
      </div>
      {outcome && !outcome.ok && st.kind === "install" && <div className="text-xs text-danger">{outcome.error}</div>}
    </div>
  );
}

export function CatalogList({ m, a }: { m: Model; a: Actions }) {
  if (m.catalog.status === "loading") return <Skeleton rows={4} />;
  if (m.catalog.status === "error") return <LoadError text={m.catalog.error} retry={a.reload} />;
  const c = m.catalog.data;
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <FileJson className="size-3.5" />
        {c.sources.length === 0 ? (
          <span>No catalog yet.</span>
        ) : (
          c.sources.map((s) => (
            <span key={s.url} className="max-w-[28rem] truncate font-mono" title={s.url}>
              {s.url}
              {s.fromCache ? " (offline copy)" : ""}
            </span>
          ))
        )}
        <Button size="xs" variant="outline" className="ml-auto" onClick={a.addCatalog.open}>
          Add catalog…
        </Button>
      </div>
      {c.entries.length === 0 ? (
        <EmptyState icon={<Package className="size-6" />} title="The catalog is empty" hint="Add a signed catalog (a web address or a file) to see services you can install." />
      ) : (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(15rem,1fr))] gap-2" aria-label="Catalog">
          {c.entries.map((e) => (
            <CatalogCard key={e.id} m={m} e={e} a={a} />
          ))}
        </div>
      )}
      {c.rejected.length > 0 && (
        <details className="rounded-lg border bg-card px-3 py-2 text-xs text-muted-foreground">
          <summary>
            {c.rejected.length} catalog {c.rejected.length === 1 ? "entry was" : "entries were"} skipped
          </summary>
          <ul className="mt-2 flex flex-col gap-1">
            {c.rejected.map((r) => (
              <li key={r.id + r.reason}>
                <span className="font-mono">{r.id}</span>: {r.reason}
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
