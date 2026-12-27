// SPDX-License-Identifier: MPL-2.0
// FS-PRIVATE-1: Settings, "Folders apps can't see": the list, one button to add a folder, one on each row to show it to apps again.
import { EyeOff } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Button, Chip } from "../kit";
import { PRIVATE_HINT, privateErrorText, type PrivateFoldersApi, type PrivateFoldersState } from "./privateFolders";

export function PrivateFolders({ api }: { api: PrivateFoldersApi }) {
  const [state, setState] = useState<PrivateFoldersState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const take = useCallback((p: Promise<PrivateFoldersState>) => {
    setBusy(true);
    void p.then((s) => (setState(s), setError(null)), (e) => setError(privateErrorText(e))).finally(() => setBusy(false));
  }, []);
  useEffect(() => take(api.get()), [api, take]);
  if (!state) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  return (
    <div className="flex flex-col gap-3" data-private-folders>
      <p className="text-sm text-muted-foreground">{PRIVATE_HINT}</p>
      {state.folders.length === 0 ? (
        <p className="text-sm text-muted-foreground" role="status">None. Apps with the files permission can see everything in your Files.</p>
      ) : (
        <ul className="flex flex-col gap-2" role="list">
          {state.folders.map((f) => (
            <li key={f.path} className="flex items-center justify-between gap-2 rounded-lg border p-2 text-sm" data-private-folder={f.path}>
              <span className="min-w-0 break-all">{f.path}</span>
              <div className="flex shrink-0 items-center gap-2">
                {!f.there && <Chip tone="neutral">Not there yet</Chip>}
                <Button size="sm" variant="outline" disabled={busy} aria-label={`Show ${f.path} to apps again`} onClick={() => take(api.remove(f.path))}>Show to apps</Button>
              </div>
            </li>
          ))}
        </ul>
      )}
      <div>
        <Button size="sm" variant="outline" disabled={busy} onClick={() => take(api.add())} data-private-add><EyeOff /> Hide a folder</Button>
      </div>
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
