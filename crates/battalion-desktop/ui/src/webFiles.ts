// SPDX-License-Identifier: MPL-2.0
// WEB-6: files in a browser. A browser has no native file dialog that reaches the server's disk, so the pickers of an app's page
// (`os_pick_file`, `os_pick_folder`) are answered by an in-app sheet over the person's own Files (FilePicker.tsx), listed through
// `GET /v1/files/<folder>`; "Upload" sends a file of the person's computer to `POST /v1/upload`; a picked file downloads from
// `GET /v1/files/<path>`. One picker code path: the desktop keeps the native dialog, the server shows this sheet.
import { CallError } from "./webTransport";

export type PickKind = "file" | "folder";

export interface FileEntry {
  name: string;
  kind: "file" | "dir" | "link";
  size: number;
}

export interface FilesApi {
  /** One page of a folder's entries (`""` is the root). */
  list(folder: string, cursor?: string | null): Promise<{ entries: FileEntry[]; cursor: string | null }>;
  /** Send `data` to `path` in the person's Files. Absent on a host whose Files are on this device (a phone): no Upload button. */
  upload?(path: string, data: Blob, overwrite?: boolean): Promise<void>;
  /** The URL that downloads `path` (an attachment). */
  downloadUrl?(path: string): string;
}

/** `a/b` -> `a/b/c`; the root is `""`. */
export const joinPath = (folder: string, name: string): string => (folder ? `${folder}/${name}` : name);

/** `a/b/c` -> `a/b`; the root's parent is the root. */
export const parentOf = (path: string): string => path.split("/").slice(0, -1).join("/");

/** Each segment percent-encoded, the slashes kept. */
export const encodePath = (path: string): string => path.split("/").map(encodeURIComponent).join("/");

/** Folders first, then files, each by name (the daemon sorts by name only). */
export const sortEntries = (e: FileEntry[]): FileEntry[] =>
  [...e].sort((a, b) => Number(b.kind === "dir") - Number(a.kind === "dir") || a.name.localeCompare(b.name));

/** Is `e` something the person may choose for `kind`? A folder can be chosen as a folder, a file as a file. */
export const pickable = (e: FileEntry, kind: PickKind): boolean => (kind === "folder" ? e.kind === "dir" : e.kind !== "dir");

export interface FilesEnv {
  fetch?: typeof fetch;
  /** The CSRF token of the session (the gateway wants it on a POST). */
  csrf: () => Promise<string | undefined>;
}

type Answer<T> = { ok?: boolean; value?: T; code?: string; error?: string } | null;

async function read<T>(r: Response): Promise<T> {
  const j = (await r.json().catch(() => null)) as Answer<T>;
  if (!j || j.ok !== true) throw new CallError(j?.code ?? `http_${r.status}`, j?.error ?? `the server answered ${r.status}`);
  return j.value as T;
}

export function createFilesApi(env: FilesEnv): Required<FilesApi> {
  const f = env.fetch ?? ((...a: Parameters<typeof fetch>) => globalThis.fetch(...a));
  return {
    async list(folder, cursor) {
      const q = cursor ? `?cursor=${encodeURIComponent(cursor)}` : "";
      const v = await read<{ entries: FileEntry[]; cursor: string | null }>(await f(`/v1/files/${encodePath(folder)}${q}`, { credentials: "same-origin" }));
      return { entries: v.entries, cursor: v.cursor ?? null };
    },
    async upload(path, data, overwrite = false) {
      const csrf = await env.csrf();
      const r = await f(`/v1/upload?path=${encodeURIComponent(path)}${overwrite ? "&overwrite=1" : ""}`, {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/octet-stream", ...(csrf ? { "x-bos-csrf": csrf } : {}) },
        body: data,
      });
      await read<{ size: number }>(r);
    },
    downloadUrl: (path) => `/v1/files/${encodePath(path)}`,
  };
}

/** BUG-HUNT-2: a list and the folder it is of. The sheet moved to a folder while another's rows were still there (a double click, a
 *  late answer), and a row then named a path that does not exist. */
export interface FolderList {
  at: string;
  entries: FileEntry[];
}
/** The rows to show in `folder`: null while its own list has not come. */
export const rowsIn = (list: FolderList | null, folder: string): FileEntry[] | null => (list?.at === folder ? list.entries : null);
/** `entries` of `at` came: a next page joins its own folder's rows, anything else starts a new list. */
export const withPage = (list: FolderList | null, at: string, entries: FileEntry[], next: boolean): FolderList => ({ at, entries: next && list?.at === at ? [...list.entries, ...entries] : entries });

/** One request for a pick: what to choose, the sheet's title, how to answer. */
export interface PickRequest {
  kind: PickKind;
  title: string;
  done: (path: string | null) => void;
}

/** The sheet's one-at-a-time queue: `request` resolves with the chosen path, or `null` when cancelled; a new request cancels the old. */
export interface PickerHost {
  request(kind: PickKind, title?: string): Promise<string | null>;
  current(): PickRequest | null;
  subscribe(cb: () => void): () => void;
}

export function createPickerHost(): PickerHost {
  let cur: PickRequest | null = null;
  const subs = new Set<() => void>();
  const set = (r: PickRequest | null) => {
    cur = r;
    subs.forEach((s) => s());
  };
  return {
    request(kind, title) {
      cur?.done(null);
      return new Promise((resolve) => {
        const req: PickRequest = {
          kind,
          title: title || (kind === "folder" ? "Choose a folder" : "Choose a file"),
          done: (p) => {
            if (cur === req) set(null);
            resolve(p);
          },
        };
        set(req);
      });
    },
    current: () => cur,
    subscribe: (cb) => (subs.add(cb), () => void subs.delete(cb)),
  };
}

/** The page's own picker host: the sheet (App) listens to it, the web `Os` asks it. */
export const pickerHost: PickerHost = createPickerHost();
