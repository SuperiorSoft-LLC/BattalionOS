// SPDX-License-Identifier: Apache-2.0
// A tab's own read of the selected target (adoptable containers, the audit log, the device set): loaded when the target
// changes, read again in place (no empty flash) whenever the model's `rev` moves (an engine event or a signed write).
import { useEffect, useRef } from "react";
import type { Load } from "../store";
import { useLoad } from "./useLoad";

export function useTargetLoad<T>(read: () => Promise<T>, key: string, rev: number): { load: Load<T>; reload: () => void; refreshing: boolean } {
  const r = useLoad(read, key);
  const first = useRef(true);
  const reload = r.reload;
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    reload();
  }, [rev, reload]);
  return r;
}
