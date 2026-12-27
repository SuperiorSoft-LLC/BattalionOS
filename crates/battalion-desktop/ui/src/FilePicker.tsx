// SPDX-License-Identifier: MPL-2.0
// WEB-6: the in-app file picker of a browser host: the person's own Files as a list in the same AppDialog as every sheet. It
// replaces the OS file dialog (`os_pick_file`, `os_pick_folder`) on `server`: choose a file or a folder, or upload one from this
// computer. The answer is the path inside the person's Files (what `os_fs_*` takes), never a path of the server's disk.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { File as FileIcon, Folder, Upload } from "lucide-react";
import { AppDialog, Button, EmptyState, RefusalBanner } from "../kit";
import { joinPath, parentOf, pickable, rowsIn, sortEntries, withPage, type FileEntry, type FilesApi, type FolderList, type PickerHost, type PickKind } from "./webFiles";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function FilePicker({ api, kind, title, done }: { api: FilesApi; kind: PickKind; title: string; done: (path: string | null) => void }) {
  const [folder, setFolder] = useState("");
  const [list, setList] = useState<FolderList | null>(null);
  const items = rowsIn(list, folder);
  // The folder shown now: an answer for another one is late and dropped.
  const shown = useRef(folder);
  shown.current = folder;
  const [more, setMore] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement>(null);

  const load = useCallback(
    (at: string, cursor?: string | null) =>
      api.list(at, cursor).then(
        (r) => {
          if (shown.current !== at) return;
          setList((old) => withPage(old, at, r.entries, !!cursor));
          setMore(r.cursor);
          setError(null);
        },
        (e) => shown.current === at && setError(errText(e)),
      ),
    [api],
  );
  useEffect(() => {
    setMore(null);
    void load(folder);
  }, [folder, load]);

  const upload = (file: File) => {
    if (!api.upload) return;
    setBusy(true);
    api.upload(joinPath(folder, file.name), file).then(
      () => {
        setBusy(false);
        void load(folder);
        if (kind === "file") done(joinPath(folder, file.name));
      },
      (e) => {
        setBusy(false);
        setError(errText(e));
      },
    );
  };

  const crumbs = folder ? folder.split("/") : [];
  return (
    <AppDialog open onOpenChange={(o) => !o && !busy && done(null)} title={title} description={folder ? `In ${folder}` : "In your Files"} footer={
      <>
        {api.upload && <input ref={input} type="file" hidden data-upload-input onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) upload(f); }} />}
        {api.upload && <Button variant="outline" disabled={busy} onClick={() => input.current?.click()}><Upload className="size-4" /> Upload</Button>}
        <Button variant="ghost" onClick={() => done(null)}>Cancel</Button>
        {kind === "folder" && <Button disabled={busy} onClick={() => done(folder)} data-pick-here>Choose this folder</Button>}
      </>
    }>
      <div className="flex flex-col gap-2" data-file-picker={kind}>
        {error && <RefusalBanner text={error} onDismiss={() => setError(null)} />}
        <nav className="flex flex-wrap items-center gap-1 text-sm" aria-label="Folder">
          <Button variant="ghost" size="sm" onClick={() => setFolder("")}>Files</Button>
          {crumbs.map((c, i) => (
            <Button key={i} variant="ghost" size="sm" onClick={() => setFolder(crumbs.slice(0, i + 1).join("/"))}>/ {c}</Button>
          ))}
        </nav>
        {folder && <Button variant="ghost" className="justify-start" onClick={() => setFolder(parentOf(folder))} data-up>.. (up one folder)</Button>}
        {items && items.length === 0 && <EmptyState icon={<Folder className="size-5" />} title="This folder is empty" />}
        <div className="flex max-h-80 flex-col overflow-y-auto" role="list" aria-label="Files">
          {sortEntries(items ?? []).map((e) => (
            <Button
              key={e.name}
              role="listitem"
              variant="ghost"
              className="justify-between"
              data-entry={e.name}
              data-kind={e.kind}
              disabled={e.kind !== "dir" && !pickable(e, kind)}
              onClick={(ev) => {
                if (ev.detail > 1) return; // the second click of a double click: the first one opened it
                const path = joinPath(folder, e.name);
                if (e.kind === "dir") setFolder(path);
                else done(path);
              }}
            >
              <span className="flex min-w-0 items-center gap-2">{e.kind === "dir" ? <Folder className="size-4 shrink-0" /> : <FileIcon className="size-4 shrink-0" />}<span className="truncate">{e.name}</span></span>
              {e.kind !== "dir" && <span className="text-xs text-muted-foreground">{e.size} B</span>}
            </Button>
          ))}
        </div>
        {more && <Button variant="outline" onClick={() => void load(folder, more)}>Show more</Button>}
      </div>
    </AppDialog>
  );
}

/** The sheet of the page's picker host: nothing when no request waits. */
export function FilePickerHost({ host, api }: { host: PickerHost; api: FilesApi }) {
  const req = useSyncExternalStore(host.subscribe, host.current);
  if (!req) return null;
  return <FilePicker key={req.title + req.kind} api={api} kind={req.kind} title={req.title} done={req.done} />;
}
