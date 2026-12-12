// SPDX-License-Identifier: Apache-2.0
// Window Lab (OS-WINMODE-1): every window presentation in one app, for QA. The main window switches its own presentation and opens
// children (a modal over it, a desktop modal, sheets, fullscreen, an overlay, a plain window). Every page installs the D-pad: arrows
// move focus, Enter presses, an unhandled Back closes a modal or sheet. Not in any catalog. docs/apps/windows.md.
import { backCloses, connect, installDpad, type Presentation, type SheetEdge, type WindowInfo } from "@battalionos/app-api";
import { useCallback, useEffect, useState } from "react";
import { CHILDREN, childSpec, EDGES, ownWid, PRESENTATIONS, viewOf, type Child } from "./lab";

const bos = connect();
const ENTRY = "/ui/index.html";
const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** This frame's own window: its row in os_win_list (the main window, or the float it is in). */
function useOwnWindow() {
  const [me, setMe] = useState<WindowInfo | null>(null);
  const [all, setAll] = useState<WindowInfo[]>([]);
  const refresh = useCallback(async () => {
    try {
      const list = await bos.windows.list();
      const wid = ownWid(location.search);
      setAll(list);
      setMe(list.find((w) => (wid ? w.wid === wid : w.main === true)) ?? null);
    } catch {
      setMe(null);
    }
  }, []);
  useEffect(() => {
    void refresh();
    return bos.windows.onEvent(() => void refresh());
  }, [refresh]);
  return { me, all, refresh };
}

/** The D-pad on this page; Back closes this window when its presentation says so. */
function useDpad(me: WindowInfo | null) {
  useEffect(
    () =>
      installDpad(document.body, {
        onBack: () => {
          if (me && backCloses(me.presentation)) void bos.windows.close(me.wid);
        },
      }),
    [me],
  );
}

function PresentPicker({ me, onError }: { me: WindowInfo; onError: (t: string | null) => void }) {
  const [edge, setEdge] = useState<SheetEdge>("bottom");
  const now = me.presentation ?? "window";
  const go = (p: Presentation) => {
    onError(null);
    bos.windows.present(me.wid, p, p === "sheet" ? { edge } : {}).catch((e) => onError(errText(e)));
  };
  return (
    <section aria-labelledby="present-h">
      <h2 id="present-h">Show this window as</h2>
      <div className="row" role="group">
        {PRESENTATIONS.map((p) => (
          <button key={p} type="button" aria-pressed={now === p} data-present={p} onClick={() => go(p)}>
            {p}
          </button>
        ))}
      </div>
      <div className="row" role="group" aria-label="Sheet edge">
        <span className="muted">Sheet edge:</span>
        {EDGES.map((e) => (
          <button key={e} type="button" aria-pressed={edge === e} data-edge={e} onClick={() => setEdge(e)}>
            {e}
          </button>
        ))}
      </div>
      <p className="muted">
        Allowed here: {(me.presentations ?? ["window"]).join(", ")}. The OS refuses the rest (try one it does not list).
      </p>
    </section>
  );
}

function Lab() {
  const { me, all, refresh } = useOwnWindow();
  const [error, setError] = useState<string | null>(null);
  const [log, setLog] = useState<string[]>([]);
  useDpad(me);
  useEffect(() => bos.windows.onEvent((e) => setLog((l) => [`${e.change} ${e.wid}${"presentation" in e ? ` -> ${e.presentation}` : ""}`, ...l].slice(0, 12))), []);
  const open = (c: Child) => {
    setError(null);
    bos.windows.open(childSpec(c, ENTRY, me?.wid)).then(refresh, (e) => setError(errText(e)));
  };
  const children = all.filter((w) => !w.main);
  if (bos.backend !== "os") return <main className="lab"><h1>Window Lab</h1><p>Window presentations need BattalionOS: install this folder's <code>dist-app</code> from the Armory (see README).</p></main>;
  return (
    <main className="lab">
      <header>
        <h1>Window Lab</h1>
        <span className="muted" data-own-presentation>{me ? `${me.wid}: ${me.presentation ?? "window"}` : "..."}</span>
      </header>
      {error && <p className="error" role="alert">{error}</p>}
      {me && <PresentPicker me={me} onError={setError} />}
      <section aria-labelledby="open-h">
        <h2 id="open-h">Open a child</h2>
        <div className="grid">
          {CHILDREN.map((c) => (
            <button key={c.id} type="button" data-open={c.id} onClick={() => open(c)}>
              {c.label}
            </button>
          ))}
        </div>
      </section>
      <section aria-labelledby="kids-h">
        <h2 id="kids-h">Open children</h2>
        {children.length === 0 ? (
          <p className="muted">None.</p>
        ) : (
          <ul>
            {children.map((w) => (
              <li key={w.wid}>
                {w.title} <span className="muted">({w.presentation ?? "window"}{w.parent ? ` over ${w.parent}` : ""})</span>{" "}
                <button type="button" onClick={() => void bos.windows.close(w.wid).then(refresh)}>Close</button>
              </li>
            ))}
          </ul>
        )}
      </section>
      <section aria-labelledby="log-h">
        <h2 id="log-h">Window events</h2>
        <ol className="log">{log.map((l, i) => <li key={i}>{l}</li>)}</ol>
      </section>
      <p className="muted">D-pad: arrows move focus, Enter presses, Esc / Back closes a modal or sheet.</p>
    </main>
  );
}

function ChildView({ child }: { child: Child | null }) {
  const { me } = useOwnWindow();
  const [error, setError] = useState<string | null>(null);
  useDpad(me);
  return (
    <main className={`child child-${me?.presentation ?? "window"}`}>
      <h1>{child?.label ?? "Child"}</h1>
      <p className="muted" data-own-presentation>{me ? `${me.wid}: ${me.presentation ?? "window"}${me.edge ? ` (${me.edge})` : ""}` : "..."}</p>
      {error && <p className="error" role="alert">{error}</p>}
      {me && <PresentPicker me={me} onError={setError} />}
      <div className="grid small" aria-label="D-pad grid">
        {Array.from({ length: 6 }, (_, i) => (
          <button key={i} type="button" data-tile={i}>Tile {i + 1}</button>
        ))}
      </div>
      {me && (
        <button type="button" data-close onClick={() => void bos.windows.close(me.wid)}>
          Close
        </button>
      )}
    </main>
  );
}

export function App() {
  const v = viewOf(location.search);
  return v.view === "lab" ? <Lab /> : <ChildView child={v.child} />;
}
