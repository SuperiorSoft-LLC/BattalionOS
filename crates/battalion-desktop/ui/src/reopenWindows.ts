// SPDX-License-Identifier: MPL-2.0
// RUNNING-TRUTH-1: the windows a person left open while the server restarted. Which windows are open is kept in the server's memory
// (its window manager), so a new server run answers "none" for an app whose window is still on the screen: taken at its word, the
// window would vanish or stay dead. So once the connection is back the shell asks per app, and opens the main windows the new run does
// not know again (at their saved place, bottom to top) and starts an app that does not run. After a mere network break the server
// still knows the windows and nothing is done.
import { mainOf, needsStart, reduce, type Model, type Win } from "./store";
import type { Os } from "./os";

/** The apps with a main window on the screen, bottom to top. */
export const openMains = (m: Model): Win[] =>
  Object.keys(m.wins ?? {}).flatMap((id) => mainOf(m, id) ?? []).sort((a, b) => (a.z ?? 0) - (b.z ?? 0));

export interface ReopenDeps {
  os: Pick<Os, "shellWinMain" | "listApps" | "startApp">;
  /** A window call of the shell (`os_win_list`, `os_win_minimize`). */
  winCall(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** The apps under way: an empty window list of one of them is not shown (the window stays as it is until it is open again). */
  pending: Set<string>;
  /** App `id`'s windows are known again: read them. */
  settled(id: string): void;
}

/** Open the main windows of `m` again that the server no longer knows. */
export async function reopenWindows(m: Model, d: ReopenDeps): Promise<void> {
  const mains = openMains(m).filter((w) => !d.pending.has(w.app));
  for (const w of mains) d.pending.add(w.app);
  for (const w of mains) {
    const id = w.app;
    try {
      const known = await d.winCall(id, "os_win_list", {});
      if (Array.isArray(known) && known.length === 0) {
        const now = await d.os.shellWinMain!(id);
        if (w.state === "minimized") await d.winCall(id, "os_win_minimize", { wid: now.wid });
        // It may be starting by itself (the server brings its owner's apps back); another person's app is started here.
        if (needsStart(reduce(m, { type: "installed-loaded", apps: await d.os.listApps() }), id)) void d.os.startApp(id).catch(() => {});
      }
    } catch {
      // Gone with the restart (removed, no right any more), or the connection broke again: the list read next says what is there.
    }
    d.pending.delete(id);
    d.settled(id);
  }
}
