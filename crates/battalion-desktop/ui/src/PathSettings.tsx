// SPDX-License-Identifier: MPL-2.0
// OS-BIN-1: the Path section of Settings: the BattalionOS Path folder by folder with each folder's tools (and the app that placed
// each), add / remove / move the person's own folders (`os_path_set_folders`; the OS tools folder is first and fixed), and "Also
// make these available in outside terminals" (`os_path_outside_terminals`). Every change applies to the next process the OS
// starts, with no restart. BOS-TERM-1: a command-line tool opens in a BattalionOS terminal window (`os_terminal_open`), never an
// outside console. Desktop only: a phone has no user PATH and reaches tools through `bos.tools` alone.
import { ArrowDown, ArrowUp, FolderPlus, SquareTerminal, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Button, Chip, Field, Input, Switch } from "../kit";
import { addFolder, moveFolder, openable, removeFolder, toolSource, userFolders, type PathApi, type PathView } from "./path";

export function PathSettings({ api }: { api: PathApi }) {
  const [view, setView] = useState<PathView | null>(null);
  const [adding, setAdding] = useState("");
  const [error, setError] = useState<string | null>(null);
  const take = (p: Promise<PathView>) => void p.then((v) => (setView(v), setError(null)), (e) => setError(String(e)));
  const load = useCallback(() => take(api.get()), [api]);
  useEffect(load, [load]);
  if (!view) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const mine = userFolders(view);
  const save = (next: string[]) => next !== mine && take(api.setFolders(next));
  const add = () => {
    const next = addFolder(mine, adding);
    if (next !== mine) take(api.setFolders(next).then((v) => (setAdding(""), v)));
  };
  return (
    <div className="flex flex-col gap-3" aria-label="BattalionOS Path" data-path-settings>
      <p className="text-sm text-muted-foreground">Programs the OS starts find these tools by name. The first folder holds the tools apps install.</p>
      <ol className="flex flex-col gap-2" role="list">
        {view.folders.map((f, i) => {
          const at = i - 1; // index among the person's folders (the OS tools folder is first)
          return (
            <li key={f.path} className="flex flex-col gap-1 rounded-lg border p-2" data-path-folder={f.os ? "os" : "user"}>
              <div className="flex items-center justify-between gap-2">
                <span className="min-w-0 truncate font-mono text-xs" title={f.path}>{f.path}</span>
                <div className="flex shrink-0 items-center gap-1">
                  {f.os && <Chip tone="neutral">OS tools</Chip>}
                  {!f.exists && <Chip tone="amber">Missing</Chip>}
                  {!f.os && (
                    <>
                      <Button variant="ghost" size="icon-sm" aria-label="Move up" title="Move up" disabled={at === 0} onClick={() => save(moveFolder(mine, at, -1))}><ArrowUp /></Button>
                      <Button variant="ghost" size="icon-sm" aria-label="Move down" title="Move down" disabled={at === mine.length - 1} onClick={() => save(moveFolder(mine, at, 1))}><ArrowDown /></Button>
                      <Button variant="ghost" size="icon-sm" aria-label="Remove from the Path" title="Remove from the Path" onClick={() => save(removeFolder(mine, at))} data-path-remove><Trash2 /></Button>
                    </>
                  )}
                </div>
              </div>
              {f.tools.length === 0 ? (
                <p className="text-xs text-muted-foreground">No tools.</p>
              ) : (
                <ul className="flex flex-wrap gap-x-3 gap-y-1" role="list">
                  {f.tools.map((t) => (
                    <li key={t.path} className={`text-xs ${t.shadowed ? "text-muted-foreground line-through" : ""}`} title={t.path} data-path-tool={t.name}>
                      <span className="font-mono">{t.name}</span>
                      {toolSource(t) && <span className="text-muted-foreground"> · {toolSource(t)}</span>}
                      {api.open && openable(t) && (
                        <Button variant="ghost" size="icon-sm" className="ml-1 align-middle" aria-label={`Open ${t.name} in a terminal`} title={`Open ${t.name} in a BattalionOS terminal`} onClick={() => void api.open!(t.name).catch((e) => setError(String(e)))} data-path-open={t.name}>
                          <SquareTerminal />
                        </Button>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </li>
          );
        })}
      </ol>
      <div className="flex items-center gap-2">
        <Input aria-label="Folder to add" placeholder="Full path of a folder" value={adding} onChange={(e) => setAdding(e.target.value)} onKeyDown={(e) => e.key === "Enter" && add()} />
        <Button size="sm" variant="outline" onClick={add} disabled={!adding.trim()} data-path-add>
          <FolderPlus /> Add
        </Button>
      </div>
      {view.userPath !== null && (
        <Field id="path-outside" label="Also make these available in outside terminals" hint={`Adds the OS tools folder, one entry, to your user PATH (${view.userPath}). Off takes it out again.`}>
          <div className="flex items-center gap-2">
            <Switch id="path-outside" checked={view.outsideTerminals} onCheckedChange={(on) => take(api.outsideTerminals(on))} aria-label="Also make these available in outside terminals" />
            <span className="text-sm">{view.outsideTerminals ? "On" : "Off"}</span>
          </div>
        </Field>
      )}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
