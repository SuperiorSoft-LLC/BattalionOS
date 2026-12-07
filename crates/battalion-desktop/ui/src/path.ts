// SPDX-License-Identifier: MPL-2.0
// OS-BIN-1: the BattalionOS Path as Settings > Path shows it (`os_path_get`), and the list edits the page makes before it sends the
// person's folders back (`os_path_set_folders`). The OS tools folder is always first and is never sent: the host keeps it.

/** One tool on the Path. `app`: the app that placed it (OS tools folder only). `shadowed`: an earlier folder has the same name. */
export interface PathTool {
  name: string;
  path: string;
  dir: string;
  app?: string;
  /** The real file under `<home>/lib/<app>/` (the entry is a link, or a `.cmd` shim on Windows). */
  target?: string;
  shadowed: boolean;
  /** `cli` (a command) or `mcp` (an MCP server an app ships). */
  kind?: "cli" | "mcp";
}
export interface PathFolder {
  path: string;
  /** The OS tools folder: first, never removed or moved. */
  os: boolean;
  exists: boolean;
  tools: PathTool[];
}
export interface PathView {
  folders: PathFolder[];
  outsideTerminals: boolean;
  /** Where the user PATH lives (`HKCU\Environment\Path`, `~/.profile`); null where there is none. */
  userPath: string | null;
}
export interface PathApi {
  get(): Promise<PathView>;
  setFolders(folders: string[]): Promise<PathView>;
  outsideTerminals(on: boolean): Promise<PathView>;
  /** BOS-TERM-1: run the tool `command` (its bare name) in a BattalionOS terminal window (`os_terminal_open`). */
  open?(command: string): Promise<void>;
}

/** BOS-TERM-1: a tool the page offers to open in a terminal window: a command (`kind` cli), the one its name runs (not shadowed). */
export const openable = (t: PathTool): boolean => (t.kind ?? "cli") === "cli" && !t.shadowed;

/** The person's own folders, in Path order (what `os_path_set_folders` takes). */
export const userFolders = (v: PathView): string[] => v.folders.filter((f) => !f.os).map((f) => f.path);

const same = (a: string, b: string) => a.replace(/[\\/]+$/, "").toLowerCase() === b.replace(/[\\/]+$/, "").toLowerCase();

/** `folder` added at the end (trimmed); unchanged when it is empty or already there. */
export function addFolder(list: string[], folder: string): string[] {
  const f = folder.trim();
  return !f || list.some((x) => same(x, f)) ? list : [...list, f];
}

export const removeFolder = (list: string[], at: number): string[] => list.filter((_, i) => i !== at);

/** Entry `at` moved one place up (`-1`) or down (`1`); unchanged at either end. */
export function moveFolder(list: string[], at: number, by: -1 | 1): string[] {
  const to = at + by;
  if (at < 0 || at >= list.length || to < 0 || to >= list.length) return list;
  const out = [...list];
  [out[at], out[to]] = [out[to]!, out[at]!];
  return out;
}

/** What a tool's line says about where it came from. */
export const toolSource = (t: PathTool): string => {
  if (t.shadowed) return "hidden by an earlier folder";
  const what = t.kind === "mcp" ? "MCP server" : "";
  const from = t.app ? `from ${t.app}` : "";
  return [what, from].filter(Boolean).join(" ");
};
