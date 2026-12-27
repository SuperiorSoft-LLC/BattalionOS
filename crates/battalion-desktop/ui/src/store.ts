// SPDX-License-Identifier: MPL-2.0
// The shell's state, pure so every app state, offline and failed install are tested without a window. One owner: the model; the views
// only read it through the selectors below. Nothing here names an app.
import type { AppStateName, ArmoryOp, ArmoryProgress, Catalog, InstalledApp, NotReady, SourceAsk, SourceSwitch } from "./os";

export type InstallPhase = { kind: "installing" } | { kind: "failed"; error: string };
/** An update, rollback or remove of this session: running, or failed with the text the Armory gave (Retry runs it again). */
export type OpPhase = { kind: "working"; op: ArmoryOp } | { kind: "failed"; op: ArmoryOp; error: string } | { kind: "not-ready"; op: ArmoryOp; version: string; reason: string; etaMs: number | null } | { kind: "source"; op: ArmoryOp; source: string; fingerprint: string; powers: string[]; message: string };

export interface Model {
  /** False until the first installed list arrives (the desktop shows a loading state, not the first-run card). */
  loaded: boolean;
  installed: InstalledApp[];
  listError: string | null;
  catalog: Catalog | null;
  /** The catalog could not be read at all (no cache either). */
  catalogError: string | null;
  catalogLoading: boolean;
  installs: Record<string, InstallPhase>;
  ops: Record<string, OpPhase>;
  /** The last progress report per app while its action runs. */
  progress: Record<string, ArmoryProgress>;
  firstRunDismissed: boolean;
  /** The apps shown inside the window, in the order they were opened; each keeps its frame (and its state) until it is closed. */
  views: string[];
  /** The view that fills the app area, or null (the desktop). A minimized view is in `views` but not active. */
  active: string | null;
  /** AND-6: apps whose phone slot ended by itself (crash, memory, reuse). Their taskbar button stays, marked ended; a tap opens them fresh. */
  ended: string[];
  /** Apps mounted in the background for an action call (`os://app-ensure`): kept as views with no window, until opened, closed or ended. */
  ensured?: string[];
  /** WM-3: each app's open windows (from the WM, `os_win_list`), by app id. */
  wins?: Record<string, Win[]>;
  /** WM-3: `bos.taskbar.groupWindows` (default true); false = one taskbar button per window. */
  groupWindows?: boolean;
  /** WINDOW-MODEL-1: the desktop's window manager is the one source of the app windows: `views` and `active` follow its main
   *  windows (`projectViews`). Off on a phone (no windows of its own: the views stay the shell's slot list). */
  wm?: boolean;
}

/** WINDOW-MODEL-1: which title-bar controls a window shows (the WM resolves every one). */
export interface WinChrome { minimize?: boolean; maximize?: boolean; close?: boolean; popOut?: boolean }

/** WM-3: one window row as the WM lists it (the fields the taskbar reads). */
export interface Win { wid: string; app: string; title: string; icon?: string | null; badge?: { count?: number; text?: string } | null; attention?: boolean; state: unknown; z?: number; /** WM-8: `inline` | `float` | `native` | `fill` (WINDOW-MODEL-1), the route and bounds the WM keeps. */ kind?: string; route?: string; bounds?: { x: number; y: number; w: number; h: number }; /** WM-7: a native window's own memory, when the runtime tells it. */ memoryMb?: number;
  /** WINDOW-MODEL-1: the app's main window (key `bos:main`), its controls, resize, minimum size and taskbar entry (default true). */
  main?: boolean; key?: string; chrome?: WinChrome; resizable?: boolean; minSize?: { w: number; h: number }; taskbar?: boolean;
  /** OS-WINMODE-1: how the shell draws it (absent: `window`), a sheet's edge, the window a modal or sheet blocks, what it may switch to. */
  presentation?: string; edge?: string; parent?: string; presentations?: string[] }

/** WINDOW-MODEL-1: app `id`'s main window, if it has one open. */
export const mainOf = (m: Model, id: string): Win | undefined => (m.wins?.[id] ?? []).find((w) => w.main === true);
/** A main window the shell draws with the app's frame: `fill` (the desktop area) or windowed (`float`). A `native` one is its own OS window. */
const drawn = (w: Win) => w.kind === "fill" || w.kind === "float";

/** WINDOW-MODEL-1: `views` and `active` from the WM's main windows. A view is open while its main window (fill or windowed) is;
 *  the active view is the topmost `fill` main window that is not minimized (minimizing it shows the one below, or the desktop). */
export function projectViews(m: Model): Model {
  if (!m.wm) return m;
  const mains = Object.values(m.wins ?? {}).flatMap((ws) => ws.filter((w) => w.main === true && drawn(w)));
  const ids = new Set(mains.map((w) => w.app));
  const keep = (id: string) => ids.has(id) || !!m.ensured?.includes(id);
  const views = [...m.views.filter(keep),...[...ids].filter((id) => !m.views.includes(id))];
  const top = mains.filter((w) => w.kind === "fill" && w.state !== "minimized").sort((a, b) => (a.z ?? 0) - (b.z ?? 0)).at(-1);
  return { ...m, views, active: top?.app ?? null };
}

/** OS-WINDOWS-1: the active fill main window (the one the fill area shows), if any. */
export const activeFill = (m: Model): Win | undefined => (m.active ? mainOf(m, m.active) : undefined);
/** OS-WINDOWS-1: the fill area and the floats share one z-order (the WM's `z`); this is the wid of the window drawn on top of the desktop:
 *  the highest z among the shown floats and the active fill main window. */
export function topDrawn(m: Model): string | undefined {
  const fill = activeFill(m);
  const cands = Object.values(m.wins ?? {}).flat().filter((w) => w.kind === "float" && w.state !== "minimized");
  if (fill?.kind === "fill" && fill.state !== "minimized") cands.push(fill);
  // On a tie the float wins: it is drawn after the fill area.
  return cands.sort((a, b) => (a.z ?? 0) - (b.z ?? 0) || (a.kind === "fill" ? -1 : b.kind === "fill" ? 1 : 0)).at(-1)?.wid;
}

export const initial: Model = { loaded: false, installed: [], listError: null, catalog: null, catalogError: null, catalogLoading: false, installs: {}, ops: {}, progress: {}, firstRunDismissed: false, views: [], active: null, ended: [] };

export type Action =
  | { type: "installed-loaded"; apps: InstalledApp[] }
  | { type: "installed-failed"; error: string }
  | { type: "catalog-loading" }
  | { type: "catalog-loaded"; catalog: Catalog }
  | { type: "catalog-failed"; error: string }
  | { type: "install-started"; id: string }
  | { type: "install-done"; id: string }
  | { type: "install-failed"; id: string; error: string }
  | { type: "op-started"; id: string; op: ArmoryOp }
  | { type: "op-done"; id: string }
  | { type: "op-failed"; id: string; op: ArmoryOp; error: string }
  | { type: "op-dismissed"; id: string }
  | { type: "op-not-ready"; id: string; version: string; reason: string; etaMs: number | null }
  /** TRUST-1: the app comes from another source; the person accepts it or not (nothing changed yet). */
  | { type: "op-source"; id: string; op: ArmoryOp; source: string; fingerprint: string; powers: string[]; message: string }
  | { type: "progress"; p: ArmoryProgress }
  | { type: "dismiss-first-run" }
  | { type: "view-open"; id: string }
  | { type: "view-minimize"; id: string }
  | { type: "view-ensure"; id: string }
  | { type: "view-close"; id: string }
  | { type: "view-ended"; id: string }
  | { type: "wins-loaded"; id: string; wins: Win[] }
  | { type: "win-closed"; id: string; wid: string }
  | { type: "group-windows"; on: boolean }
  | { type: "wm"; on: boolean };

const without = <T,>(r: Record<string, T>, id: string): Record<string, T> => {
  const { [id]: _gone, ...rest } = r;
  return rest;
};

export function reduce(m: Model, a: Action): Model {
  switch (a.type) {
    case "installed-loaded": {
      // An app that is gone (removed) has no view: its frame ends with it.
      const gone = (id: string) => !a.apps.some((x) => x.id === id && x.state !== "absent" && x.state !== "removing");
      const views = m.views.filter((id) => !gone(id));
      // BOS-ARMORY-APP-1: its windows end with it too (the Armory removing itself left an empty window frame on the desktop).
      const wins = m.wins && Object.fromEntries(Object.entries(m.wins).filter(([id]) => !gone(id)));
      return { ...m, loaded: true, installed: a.apps, listError: null, views, ...(wins ? { wins } : {}), active: m.active && views.includes(m.active) ? m.active : null };
    }
    case "installed-failed":
      return { ...m, loaded: true, listError: a.error };
    case "catalog-loading":
      return { ...m, catalogLoading: true };
    case "catalog-loaded":
      return { ...m, catalog: a.catalog, catalogError: null, catalogLoading: false };
    case "catalog-failed":
      return { ...m, catalogError: a.error, catalogLoading: false };
    case "install-started":
      // TRUST-1: an accepted different-source prompt gives way to the install it answered.
      return { ...m, installs: { ...m.installs, [a.id]: { kind: "installing" } }, ops: m.ops[a.id]?.kind === "source" ? without(m.ops, a.id) : m.ops, progress: without(m.progress, a.id) };
    case "install-done":
      return { ...m, installs: without(m.installs, a.id), progress: without(m.progress, a.id) };
    case "install-failed":
      return { ...m, installs: { ...m.installs, [a.id]: { kind: "failed", error: a.error } }, progress: without(m.progress, a.id) };
    case "op-started":
      return { ...m, ops: { ...m.ops, [a.id]: { kind: "working", op: a.op } }, progress: without(m.progress, a.id) };
    case "op-done":
    case "op-dismissed":
      return { ...m, ops: without(m.ops, a.id), progress: without(m.progress, a.id) };
    case "op-failed":
      return { ...m, ops: { ...m.ops, [a.id]: { kind: "failed", op: a.op, error: a.error } }, progress: without(m.progress, a.id) };
    case "op-not-ready":
      return { ...m, ops: { ...m.ops, [a.id]: { kind: "not-ready", op: "update", version: a.version, reason: a.reason, etaMs: a.etaMs } }, progress: without(m.progress, a.id) };
    case "op-source":
      return { ...m, installs: without(m.installs, a.id), ops: { ...m.ops, [a.id]: { kind: "source", op: a.op, source: a.source, fingerprint: a.fingerprint, powers: a.powers, message: a.message } }, progress: without(m.progress, a.id) };
    case "progress":
      return { ...m, progress: { ...m.progress, [a.p.id]: a.p } };
    case "dismiss-first-run":
      return { ...m, firstRunDismissed: true };
    case "view-open":
      return { ...m, views: m.views.includes(a.id) ? m.views : [...m.views, a.id], active: a.id, ensured: m.ensured?.filter((id) => id !== a.id), ended: m.ended.filter((id) => id !== a.id) };
    case "view-ensure":
      // Mounted for its page's sake, never shown: the active view and the window order stay as they are.
      return m.views.includes(a.id) ? m : { ...m, views: [...m.views, a.id], ensured: [...(m.ensured ?? []), a.id], ended: m.ended.filter((id) => id !== a.id) };
    case "view-minimize":
      return { ...m, active: m.active === a.id ? null : m.active };
    case "view-close":
      return { ...m, views: m.views.filter((id) => id !== a.id), active: m.active === a.id ? null : m.active, ensured: m.ensured?.filter((id) => id !== a.id), ended: m.ended.filter((id) => id !== a.id) };
    case "view-ended":
      return { ...m, views: m.views.filter((id) => id !== a.id), active: m.active === a.id ? null : m.active, ended: m.ended.includes(a.id) ? m.ended : [...m.ended, a.id] };
    case "wins-loaded":
      return projectViews({ ...m, wins: a.wins.length ? { ...(m.wins ?? {}), [a.id]: a.wins } : without(m.wins ?? {}, a.id) });
    case "win-closed": {
      const left = (m.wins?.[a.id] ?? []).filter((w) => w.wid !== a.wid);
      return projectViews({ ...m, wins: left.length ? { ...(m.wins ?? {}), [a.id]: left } : without(m.wins ?? {}, a.id) });
    }
    case "group-windows":
      return { ...m, groupWindows: a.on };
    case "wm":
      return { ...m, wm: a.on };
  }
}

/** What one app is, for the Armory and the desktop. An install of this session (installing, failed) wins over the stored state. */
export type AppView =
  | { kind: "available" }
  | { kind: "incompatible" }
  | { kind: "unavailable"; reason: string }
  | { kind: "installing"; stage: string }
  | { kind: "failed"; error: string }
  | { kind: "installed"; running: boolean; version: string };

const STAGE: Partial<Record<AppStateName, string>> = { downloading: "Downloading", verifying: "Verifying", initialising: "Setting up", updating: "Updating", removing: "Removing" };
/** The journal's step names, as the Armory reports them, in words. */
const STEP: Record<string, string> = { download: "Downloading", verify: "Verifying", unpack: "Unpacking", place: "Placing files", prepare: "Waiting for the app", init: "Setting up", stop: "Stopping", switch: "Switching version", start: "Starting", done: "Done", mark: "Removing", delete: "Removing files", forget: "Finishing" };
const mb = (n: number) => (n / 1048576).toFixed(n < 10485760 ? 1 : 0);

/** What the progress bar and its caption show: the stage in words and the percent (null = no measure, a moving bar). */
/** UPDATE-LIVE-1: "about 1 min", "about 20 s"; null when the app gave no estimate. */
export function aboutText(ms: number | null | undefined): string | null {
  if (ms == null || !(ms > 0)) return null;
  const s = Math.ceil(ms / 1000);
  return s < 60 ? `about ${s} s` : `about ${Math.round(s / 60)} min`;
}
/** "Agent Hub will update when its agents finish their current step (about 1 min)." */
export const waitText = (label: string, reason: string, etaMs?: number | null): string => {
  const about = aboutText(etaMs);
  return `${label} will update when ${reason}${about ? ` (${about})` : ""}.`;
};

export function progressOf(m: Model, id: string): { text: string; percent: number | null } | null {
  const p = m.progress[id];
  if (!p) return null;
  if (p.stage === "prepare" && p.reason) return { text: waitText(labelOf(m, id), p.reason, p.etaMs), percent: null };
  const text = STEP[p.stage] ?? p.stage;
  const known = p.percent != null;
  return { text: known && p.total ? `${text}: ${mb(p.bytes ?? 0)} of ${mb(p.total)} MB (${p.percent}%)` : text, percent: known ? p.percent! : null };
}
/** REF-UI-5: the app id of a folder install's live progress. The folder's app id is known only once the host answers, so while it
 *  runs its reports are the ones (install or update) that no catalog install, op of this session or the OS row (`skip`) owns. */
export function folderProgressId(m: Model, skip: string[] = []): string | null {
  const ids = Object.keys(m.progress).filter((id) => !skip.includes(id) && !m.installs[id] && !m.ops[id] && (m.progress[id]!.op === "install" || m.progress[id]!.op === "update"));
  return ids[ids.length - 1] ?? null;
}
const RUNNING: AppStateName[] = ["running", "starting", "stopping"];

export function appView(m: Model, id: string): AppView {
  const phase = m.installs[id];
  if (phase?.kind === "failed") return { kind: "failed", error: phase.error };
  const inst = m.installed.find((a) => a.id === id);
  if (inst?.state === "failed") return { kind: "failed", error: "The app failed. Install it again to repair it." };
  const stage = inst ? STAGE[inst.state] : undefined;
  const live = m.progress[id] ? STEP[m.progress[id]!.stage] : undefined;
  if (stage) return { kind: "installing", stage: live ?? stage };
  if (phase?.kind === "installing") return { kind: "installing", stage: live ?? "Installing" };
  if (inst && inst.state !== "absent") return { kind: "installed", running: RUNNING.includes(inst.state), version: inst.version };
  const entry = m.catalog?.apps.find((c) => c.id === id);
  if (entry && !entry.compatible) return { kind: "incompatible" };
  if (entry?.unavailable) return { kind: "unavailable", reason: entry.unavailable };
  return { kind: "available" };
}

/** BOS-32: opening an installed app that is not running starts it. Decided on a model that HAS the app: a window that has just
 *  opened (`--open <id>`, the first start) holds an empty list until the first read, and would otherwise skip the start. */
export const needsStart = (m: Model, id: string): boolean => { const v = appView(m, id); return v.kind === "installed" && !v.running; };

/** OS-CLI-ONLY-1: the installed apps there is something to open for: [`desktopIds`] without the tool-only packages. */
export const openableIds = (m: Model): string[] => desktopIds(m).filter((id) => !m.installed.find((a) => a.id === id)?.toolOnly);

/** The installed apps (the Armory's list): any state but absent and being removed. */
export const desktopIds = (m: Model): string[] => m.installed.filter((a) => a.state !== "absent" && a.state !== "removing").map((a) => a.id);

/** Taskbar entries: the apps with a live process (running dot), and a failed one (badge). */
export interface TaskItem { id: string; running: boolean; badge: boolean; mark: string | null }
export const taskItems = (m: Model): TaskItem[] =>
  m.installed
    .filter((a) => RUNNING.includes(a.state) || a.state === "failed")
    .map((a) => ({ id: a.id, running: a.state === "running", badge: a.state === "failed", mark: a.badge ?? null }));

/** BG-REBUILD (2dcd348a): the apps whose window list the shell reads: every app with a view and every running app. A desktop rebuilt
 *  after "Run OS in background" has no views yet, so a running app's open native windows are read here, not left to its next
 *  window event (until then its button said "running in the background, no window"). */
export const winListIds = (m: Model): string[] =>
  [...m.views, ...taskItems(m).filter((t) => t.running).map((t) => t.id)].filter((id, i, all) => all.indexOf(id) === i);

/** A taskbar button: a live or failed app (`taskItems`), and any app with a view, even one that stopped. `active` = it fills the app area. */
/** `ended` (AND-6): the app's phone slot ended; the button stays, not running, and a tap opens the app fresh (as Windows shows a closed app). */
/** WM-3: `key` is unique per button; `windows` are the app's open windows (grouped), or the one window of an ungrouped button (`wid`).
 *  `mark` is the app badge (`os_badge`), or, when there is none, the sum of its windows' counts. `attention`: a window asks for it. */
export interface BarWindow { wid: string; title: string; icon: string | null; mark: string | null; attention: boolean; minimized: boolean; memoryMb: number | null }
export interface BarItem extends TaskItem { key: string; open: boolean; active: boolean; ended: boolean; windows: BarWindow[]; wid?: string; attention: boolean;
  /** BOS-EXIT-TASKBAR-1: the app runs with no view and no window left (its window was closed; its process goes on). The button says
   *  so, and its menu ends the app (`os_stop_app`). */ background?: boolean; /** MIN-FLOAT-1: the button of one float window (its own entry, never folded into its app's). */ float?: boolean;
  /** WINDOW-MODEL-1: the app's main window this button stands for (its wid, minimized, its kind). */ main?: { wid: string; minimized: boolean; kind: string } }

const winMark = (w: Win): string | null => (w.badge?.text ? w.badge.text : w.badge?.count ? String(w.badge.count) : null);
const barWindow = (w: Win): BarWindow => ({ wid: w.wid, title: w.title, icon: w.icon ?? null, mark: winMark(w), attention: w.attention === true, minimized: w.state === "minimized" && w.kind !== "native", memoryMb: typeof w.memoryMb === "number" ? w.memoryMb : null });
/** WM-8: a native window is a real OS window (it minimizes into the OS taskbar), so the BOS taskbar never shows it as minimized. */
/** The sum of the windows' counts, or null when none has one. */
export const winCountSum = (ws: readonly Win[]): number | null => {
  const counts = ws.map((w) => w.badge?.count ?? 0);
  const sum = counts.reduce((a, b) => a + b, 0);
  return sum > 0 ? sum : null;
};

export const barItems = (m: Model): BarItem[] => {
  const live = taskItems(m);
  // WINDOW-MODEL-1: one rule for every window: an app has a button while it has a window with a taskbar entry (not only while its
  // process runs or a view is open), so a popped-out window of a stopped UI-only app is never lost from the taskbar.
  const windowed = Object.entries(m.wins ?? {}).filter(([, ws]) => ws.some((w) => w.taskbar !== false)).map(([id]) => id);
  const extra = [...m.views, ...(m.ended ?? []), ...windowed].filter((id, i, all) => all.indexOf(id) === i && !live.some((t) => t.id === id)).map((id) => ({ id, running: false, badge: false, mark: m.installed.find((a) => a.id === id)?.badge ?? null }));
  const group = m.groupWindows !== false;
  // The window on top of the desktop (the one a click on its button minimizes, as on Windows): a float (a windowed main window is one
  // too) or the active fill main window, in one z-order (OS-WINDOWS-1). A covered window's button brings it forward instead.
  const topFloat = topDrawn(m);
  return [...live, ...extra].flatMap((t): BarItem[] => {
    const ended = (m.ended ?? []).includes(t.id) && !m.views.includes(t.id);
    const all = ended ? [] : [...(m.wins?.[t.id] ?? [])].filter((w) => w.taskbar !== false).sort((a, b) => (a.z ?? 0) - (b.z ?? 0));
    // WINDOW-MODEL-1: the app's button IS its main window; the button's list holds the app's other windows.
    const main = mainOf(m, t.id);
    const hiddenMain = main?.taskbar === false;
    // MIN-FLOAT-1: a float is drawn by the OS above every app view, so it is a window of the desktop, not of its app's view: it gets
    // its own button (minimized or not), and the app's button never restores it (restoring the app keeps a minimized float hidden).
    const wins = all.filter((w) => w.kind !== "float" && !w.main);
    const floats = all.filter((w) => w.kind === "float" && !w.main).map((w): BarItem => {
      const bw = barWindow(w);
      return { ...t, running: false, open: false, active: !bw.minimized && w.wid === topFloat, ended: false, key: `${t.id}/${w.wid}`, wid: w.wid, float: true, mark: bw.mark, badge: false, windows: [bw], attention: bw.attention };
    });
    // A main window that asked for no entry: the app's button goes unless something else keeps it (its process, its other windows).
    if (hiddenMain && wins.length === 0 && !live.some((x) => x.id === t.id)) return floats;
    const sum = winCountSum(wins);
    const mainUp = main !== undefined && main.state !== "minimized" && (main.kind === "fill" ? m.active === t.id && main.wid === topFloat : main.wid === topFloat || main.kind === "native");
    const open = m.views.includes(t.id) || main !== undefined;
    const base = { ...t, running: ended ? false : t.running, open, background: !ended && t.running && !open && all.length === 0, active: m.wm && main ? mainUp : m.active === t.id, ended, ...(main ? { main: { wid: main.wid, minimized: main.state === "minimized", kind: main.kind ?? "fill" } } : {}) };
    if (group || wins.length === 0) {
      return [{ ...base, key: t.id, mark: t.mark ?? (sum === null ? null : String(sum)), windows: wins.map(barWindow), attention: wins.some((w) => w.attention === true) }, ...floats];
    }
    // Ungrouped ("never combine"): one button per window, each with its own badge and attention.
    return [...wins.map((w) => { const bw = barWindow(w); return { ...base, key: `${t.id}/${w.wid}`, wid: w.wid, mark: bw.mark, windows: [bw], attention: bw.attention }; }), ...floats];
  });
};

/** What the app area shows for a view: the page, or the app's state (with Retry where starting it again helps). */
export type Area = { kind: "frame" } | { kind: "status"; text: string; retry: boolean };
export function areaOf(m: Model, id: string): Area {
  const a = m.installed.find((x) => x.id === id);
  switch (a?.state) {
    case "running":
      return { kind: "frame" };
    case "starting":
    case "initialising":
      return { kind: "status", text: "Starting…", retry: false };
    case "stopping":
      return { kind: "status", text: "Stopping…", retry: false };
    case "updating":
      return { kind: "status", text: "Updating…", retry: false };
    case "failed":
      return { kind: "status", text: "The app stopped working.", retry: true };
    case undefined:
    case "absent":
    case "removing":
      return { kind: "status", text: "The app is not installed.", retry: false };
    default:
      return { kind: "status", text: "The app is stopped.", retry: true };
  }
}

/** Offline means the list is a cache, or nothing could be read. A source error beside a live list is only a warning. */
export interface Offline { offline: boolean; reason: string | null }
export function offline(m: Model): Offline {
  if (m.catalogError) return { offline: true, reason: m.catalogError };
  const c = m.catalog;
  if (!c) return { offline: false, reason: null };
  if (c.fromCache) return { offline: true, reason: c.sourceErrors[0] ?? "Showing the last saved list." };
  if (c.sourceErrors.length) return { offline: false, reason: c.sourceErrors[0]! };
  return { offline: false, reason: null };
}

/** Browse list: apps not installed first. */
export const browseIds = (m: Model): string[] => {
  const ids = (m.catalog?.apps ?? []).map((a) => a.id);
  const isIn = (id: string) => m.installed.some((a) => a.id === id && a.state !== "absent");
  return [...ids.filter((i) => !isIn(i)), ...ids.filter(isIn)];
};

/** The first-run card shows once the list is known and empty, until it is dismissed or an install starts. */
export const showFirstRun = (m: Model): boolean => m.loaded && !m.listError && desktopIds(m).length === 0 && !m.firstRunDismissed && Object.keys(m.installs).length === 0;

/** "battalion-notes" -> "Battalion Notes": the catalog carries ids only, so the label is derived from the id. */
export const appLabel = (id: string): string => id.split("-").filter(Boolean).map((w) => w[0]!.toUpperCase() + w.slice(1)).join(" ");

/** What the Armory shows for an app: its name from the installed manifest, else the catalog, else a label made of the id. */
export const labelOf = (m: Model, id: string): string => m.installed.find((a) => a.id === id)?.name || m.catalog?.apps.find((a) => a.id === id)?.name || appLabel(id);
/** Its icon (a data URL or an https URL), or null for the generic glyph. */
export const iconOf = (m: Model, id: string): string | null => m.installed.find((a) => a.id === id)?.icon || m.catalog?.apps.find((a) => a.id === id)?.icon || null;
/** The newer version on offer for an installed app, or null. */
export const availableOf = (m: Model, id: string): string | null => m.installed.find((a) => a.id === id)?.available ?? null;
/** The version a rollback goes back to, or null. */
export const previousOf = (m: Model, id: string): string | null => m.installed.find((a) => a.id === id)?.previous ?? null;
/** ARMORY-CHANNEL-SWITCH: the channels the picker offers, from the catalog entry: stable, prerelease, nightly first (in that
 *  order, when listed), then any other. Empty when the catalog names none (the picker is hidden). */
export const channelsOf = (m: Model, id: string): string[] => {
  const listed = m.installed.find((a) => a.id === id)?.channels ?? [];
  const known = ["stable", "prerelease", "nightly"];
  return [...known.filter((c) => listed.includes(c)), ...listed.filter((c) => !known.includes(c)).sort()];
};
/** Compare dotted versions numerically ("0.8.10" > "0.8.8"); a pre-release suffix sorts before its release. */
export const compareVersions = (a: string, b: string): number => {
  const [ca, pa = ""] = a.split("-", 2);
  const [cb, pb = ""] = b.split("-", 2);
  const na = ca!.split(".").map(Number), nb = cb!.split(".").map(Number);
  for (let i = 0; i < Math.max(na.length, nb.length); i++) {
    const d = (na[i] ?? 0) - (nb[i] ?? 0);
    if (d) return Math.sign(d);
  }
  if (pa === pb) return 0;
  return pa === "" ? 1 : pb === "" ? -1 : pa < pb ? -1 : 1;
};
/** ARMORY-CHANNEL-SWITCH: what the picker says about the app's current channel. `none`: the channel has no build yet; `stays`:
 *  its build is older than the installed one, so the app stays where it is (never a silent downgrade, no update offered). */
export type ChannelNote = { kind: "none" } | { kind: "stays"; installed: string; channel: string } | null;
export const channelNoteOf = (m: Model, id: string): ChannelNote => {
  const a = m.installed.find((x) => x.id === id);
  if (!a || !(a.channels ?? []).length) return null;
  if (!a.channelVersion) return { kind: "none" };
  return compareVersions(a.channelVersion, a.version) < 0 ? { kind: "stays", installed: a.version, channel: a.channel } : null;
};
export const channelText = (n: ChannelNote): string | null =>
  n?.kind === "none" ? "No builds on this channel yet" : n?.kind === "stays" ? `Stays on ${n.installed} until ${n.channel} passes it` : null;
/** UPDATE-LIVE-1: the version "Later" was chosen for. */
export const pendingOf = (m: Model, id: string): string | null => m.installed.find((a) => a.id === id)?.pendingUpdate ?? null;

/** REF-UI-3: the one runner of an app op (install, update, rollback, remove): run it, ALWAYS reload the installed list (a failed
 *  install too, so the view shows what the host left), and keep the error for Retry when it fails. Only this app's phase changes.
 *  An install keeps its own phase (`installs`: the view's installing / failed); the other ops keep theirs in `ops`. */
export interface OpFlow { run(id: string, op: ArmoryOp): Promise<NotReady | SourceAsk | void>; listApps(): Promise<InstalledApp[]> }
export async function runAppOp(f: OpFlow, dispatch: (a: Action) => void, id: string, op: ArmoryOp, errText: (e: unknown) => string): Promise<boolean> {
  const install = op === "install";
  dispatch(install ? { type: "install-started", id } : { type: "op-started", id, op });
  let ok = true;
  try {
    const r = await f.run(id, op);
    if (r && "confirm" in r) {
      ok = false;
      dispatch({ type: "op-source", id, op, source: r.source, fingerprint: r.fingerprint, powers: r.powers ?? [], message: r.message });
    } else if (r && r.notReady) {
      ok = false;
      dispatch({ type: "op-not-ready", id, version: r.version, reason: r.reason, etaMs: r.etaMs ?? null });
    }
  } catch (e) {
    ok = false;
    dispatch(install ? { type: "install-failed", id, error: errText(e) } : { type: "op-failed", id, op, error: errText(e) });
  }
  try {
    dispatch({ type: "installed-loaded", apps: await f.listApps() });
  } catch (e) {
    if (ok) dispatch({ type: "installed-failed", error: errText(e) });
  }
  if (ok) dispatch(install ? { type: "install-done", id } : { type: "op-done", id });
  return ok;
}

/** The install flow ("it auto installs then should appear on the desktop"): install, then reload the installed list so the icon appears. */
export interface Flow { install(id: string): Promise<void>; listApps(): Promise<InstalledApp[]> }
export const runInstall = (f: Flow, dispatch: (a: Action) => void, id: string, errText: (e: unknown) => string): Promise<boolean> =>
  runAppOp({ run: (i) => f.install(i), listApps: () => f.listApps() }, dispatch, id, "install", errText);

/** Update, rollback or remove (REF-UI-3: the same runner as install). */
export const runOp = runAppOp;

/** BOS-29: the Armory is part of the OS, not an app. Its desktop icon has this fixed id (a colon never occurs in an app id); nothing about it is stored in app.json or the catalog. */
export const ARMORY_ICON = "os:armory";
/** The desktop's icons: the Armory first, then one per installed app. It is always there (no app installed, offline) and is not in the installed list. */
export const iconIds = (m: Model): string[] => [ARMORY_ICON, ...openableIds(m)];
/** BOS-ARMORY-APP-1: the installed app that holds `armory.manage` (the Armory app), if one is. */
export const managerOf = (m: Model): string | null => m.installed.find((a) => a.manager)?.id ?? null;
/** PHONE-ARMORY-1: what "Open Armory" opens: the Armory app when one is installed (desktop and phone alike), else the phone's
 *  built-in panel (its fallback), else on the desktop the "no Armory" notice with Repair Armory. */
export const armoryTarget = (phone: boolean, manager: string | null): "app" | "panel" | "missing" => (manager ? "app" : phone ? "panel" : "missing");
/** APPS-LATEST-1 (one Armory only): Start's app list. The Armory app is left out: Start's own "Armory" entry opens it (or the
 *  built-in panel when it is missing or broken), so Start names the Armory once. */
export const startAppIds = (m: Model): string[] => { const manager = managerOf(m); return openableIds(m).filter((id) => id !== manager); };
/** PHONE-ARMORY-1: the home screen's icons: the built-in Armory icon only on a phone without the Armory app (no duplicate). */
export const homeIcons = (m: Model, phone: boolean): string[] => (phone && !managerOf(m) ? iconIds(m) : openableIds(m));

/** KEY-MISMATCH-UPDATE-1: the sources offering installed app `id` under another publisher key (never an update). */
export const switchesOf = (m: Model, id: string): SourceSwitch[] => m.catalog?.switches?.[id] ?? [];
/** The newer version another publisher offers ("Test version X from <source>"), when this device can install it. */
export const testOfferOf = (m: Model, id: string): SourceSwitch | null => switchesOf(m, id).find((s) => s.newer && !!s.fingerprint && !s.unavailable && !!s.version) ?? null;
/** A source as a person reads it: a local repo by its name, a paired PC as "your PC", a catalog url as it is. */
export const sourceLabel = (source: string): string => (source.startsWith("local:") ? source.slice(6) : source.startsWith("pc:") ? "your PC" : source);
/** The confirm before a source switch: the new key's fingerprint, that it replaces the publisher, that data is kept, the way back. */
export const switchConfirmText = (app: string, s: SourceSwitch): string =>
  `Install ${app}${s.version ? ` ${s.version}` : ""} from ${sourceLabel(s.source)}? It is signed by another publisher, key fingerprint ${s.fingerprint}. ` +
  `This replaces the installed app's publisher: from now on its updates come from ${sourceLabel(s.source)} only. Its data is kept. ` +
  `To go back, open Details and switch to the release source.`;
