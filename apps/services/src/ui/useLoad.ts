// SPDX-License-Identifier: Apache-2.0
// A panel's own read (logs, backups): loading, data or error, read again when `key` changes. A reload keeps the last data
// on screen while it runs, so a refresh never flashes an empty panel.
import { useCallback, useEffect, useRef, useState } from "react";
import { errText } from "../api";
import { refusalText, type Load } from "../store";

export function useLoad<T>(read: () => Promise<T>, key: string): { load: Load<T>; reload: () => void; refreshing: boolean } {
  const [load, setLoad] = useState<Load<T>>({ status: "loading" });
  const [refreshing, setRefreshing] = useState(false);
  const readRef = useRef(read);
  readRef.current = read;
  const seq = useRef(0);
  const run = useCallback(() => {
    const n = ++seq.current;
    setRefreshing(true);
    readRef.current().then(
      (data) => n === seq.current && (setLoad({ status: "ready", data }), setRefreshing(false)),
      (e) => n === seq.current && (setLoad((l) => (l.status === "ready" ? l : { status: "error", error: refusalText(errText(e)) })), setRefreshing(false)),
    );
  }, []);
  useEffect(() => {
    setLoad({ status: "loading" });
    run();
  }, [key, run]);
  return { load, reload: run, refreshing };
}
