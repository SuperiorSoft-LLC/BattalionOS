// SPDX-License-Identifier: MPL-2.0
// FS-PRIVATE-1: Settings, "Folders apps can't see" (`os_fs_private_*`, right `os.settings`). The words and the calls of the section;
// `PrivateFoldersSettings.tsx` draws it. The list and its rules are the host's (`fs.private` in os.json).

/** `os_fs_private_get`: the Files folder and the folders in it that apps cannot reach. `there`: the folder exists now. */
export interface PrivateFoldersState { root: string; folders: { path: string; there: boolean }[] }

export interface PrivateFoldersApi {
  get(): Promise<PrivateFoldersState>;
  /** Choose a folder and hide it. Cancelled: the list as it was. */
  add(): Promise<PrivateFoldersState>;
  remove(path: string): Promise<PrivateFoldersState>;
}

type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

/** The calls over `invoke`. A host without a folder dialog of its own (`noPicker`: a browser) gets the in-app picker over Files. */
export function privateFoldersApi(invoke: Invoke, noPicker: (e: unknown) => boolean, pick: (title: string) => Promise<string | null>): PrivateFoldersApi {
  const get = () => invoke("os_fs_private_get") as Promise<PrivateFoldersState>;
  return {
    get,
    add: async () => {
      try {
        return (await invoke("os_fs_private_add")) as PrivateFoldersState;
      } catch (e) {
        if (!noPicker(e)) throw e;
      }
      const path = await pick("Choose a folder to hide from apps");
      return path === null ? get() : ((await invoke("os_fs_private_add", { path })) as PrivateFoldersState);
    },
    remove: (path) => invoke("os_fs_private_remove", { path }) as Promise<PrivateFoldersState>,
  };
}

export const PRIVATE_TITLE = "Folders apps can't see";
export const PRIVATE_HINT = "Apps, paired computers and browsers can't open, change or list these folders. You still can, outside BattalionOS.";
export const ADMINS_ONLY = "Only an admin of this computer can see and change this list.";

/** A refusal in plain words: no command names, rights or codes. */
export function privateErrorText(e: unknown): string {
  const text = e instanceof Error ? e.message : String((e as { message?: unknown } | null)?.message ?? e);
  if (/needs the right/.test(text)) return ADMINS_ONLY;
  const plain = text.replace(/\s*\[[a-z_]+\]\s*$/, "");
  return plain.charAt(0).toUpperCase() + plain.slice(1) + (/[.!?]$/.test(plain) ? "" : ".");
}
