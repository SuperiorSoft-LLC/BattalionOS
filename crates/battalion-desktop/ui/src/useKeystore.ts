// SPDX-License-Identifier: MPL-2.0
// CM-UI3: the one owner of the vault's state in the shell. Reads the status once, follows `os://keystore`, and holds the sheet that is
// open (create or unlock) with the callers waiting on it (`askUnlock`: every locked call queued behind one sheet; all go on once it
// is unlocked, all get their error back on Cancel).
import { useCallback, useEffect, useRef, useState } from "react";
import { requestReason, type KeystoreApi, type VaultStatus } from "./keystore";

/** `line`: SVC-APP-2, the sheet was opened for an app (`os://keystore-request`): what it says instead of the generic reason. */
export type Sheet = { kind: "create" | "unlock"; why: string | null; line?: string } | null;

export function useKeystore(api: KeystoreApi | undefined) {
  const [status, setStatus] = useState<VaultStatus | null>(null);
  const [sheet, setSheet] = useState<Sheet>(null);
  const waiting = useRef<((ok: boolean) => void)[]>([]);
  const statusRef = useRef(status);
  statusRef.current = status;

  useEffect(() => {
    if (!api) return;
    let live = true;
    api.status().then((s) => live && setStatus(s), () => live && setStatus(null));
    const off = api.onChange((s) => live && setStatus(s));
    // SVC-APP-2: an app's process part asked for the keystore: the same sheet, naming the app and its reason. The app hears the
    // keystore event once it is open; Cancel only closes the sheet.
    const offReq = api.onRequest?.((r) => {
      if (!live) return;
      void api.status().then(
        (s) => {
          setStatus(s);
          if (!s.unlocked) setSheet((cur) => cur ?? { kind: s.exists ? "unlock" : "create", why: null, line: requestReason(r, s.exists) });
        },
        () => undefined,
      );
    });
    return () => {
      live = false;
      off();
      offReq?.();
    };
  }, [api]);

  const settle = useCallback((ok: boolean) => {
    const w = waiting.current;
    waiting.current = [];
    setSheet(null);
    for (const f of w) f(ok);
  }, []);

  /** A call found the vault locked (or missing): show the sheet and wait for the person. */
  const askUnlock = useCallback(
    (why: string | null = null): Promise<boolean> => {
      if (!api) return Promise.resolve(false);
      return new Promise<boolean>((resolve) => {
        waiting.current.push(resolve);
        void api.status().then(
          (s) => {
            setStatus(s);
            if (s.unlocked) return settle(true); // unlocked meanwhile (another window, a second call)
            setSheet((cur) => cur ?? { kind: s.exists ? "unlock" : "create", why });
          },
          () => setSheet((cur) => cur ?? { kind: statusRef.current?.exists === false ? "create" : "unlock", why }),
        );
      });
    },
    [api, settle],
  );

  const unlock = useCallback(async (pass: string, stayOpen = false) => {
    const s = await api!.unlock(pass, stayOpen);
    setStatus(s);
    settle(true);
  }, [api, settle]);

  const create = useCallback(async (pass: string) => {
    const s = await api!.create(pass);
    setStatus(s);
    settle(true);
  }, [api, settle]);

  const cancel = useCallback(() => settle(false), [settle]);

  const lockNow = useCallback(async () => {
    await api!.lock();
    setStatus(await api!.status());
  }, [api]);

  const saveSettings = useCallback(async (s: { lockAfterMs?: number; lockOnOsLock?: boolean }) => setStatus(await api!.settings(s)), [api]);

  /** The indicator or Settings asked: create when there is none, unlock when locked. */
  const open = useCallback((kind: "create" | "unlock") => setSheet({ kind, why: null }), []);

  return { available: !!api && status !== null, status, sheet, askUnlock, unlock, create, cancel, lockNow, saveSettings, open };
}

export type Keystore = ReturnType<typeof useKeystore>;
