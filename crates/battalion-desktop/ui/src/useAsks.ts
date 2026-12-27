// SPDX-License-Identifier: MPL-2.0
// OS-ASK-QUEUE-5: the OS queue of requests to the person, oldest first. A request that arrives (`os://ask-request`) joins it and the
// ask window opens by itself; one that closes elsewhere (`os://ask-closed`: withdrawn by its asker) leaves it. The list is read once
// at start, so a request posted before the window listened is not lost.
import { useCallback, useEffect, useState } from "react";
import type { AskAnswer, AskApi, AskRequest } from "./os";

export function addAsk(q: AskRequest[], r: AskRequest): AskRequest[] {
  return q.some((x) => x.id === r.id) ? q : [...q, r];
}

export function dropAsk(q: AskRequest[], id: string): AskRequest[] {
  return q.filter((x) => x.id !== id);
}

export function useAsks(ask: AskApi | undefined) {
  const [queue, setQueue] = useState<AskRequest[]>([]);
  useEffect(() => {
    if (!ask) return;
    const off1 = ask.onRequest((r) => setQueue((q) => addAsk(q, r)));
    const off2 = ask.onClosed((id) => setQueue((q) => dropAsk(q, id)));
    void ask.list().then((all) => setQueue((q) => all.reduce(addAsk, q))).catch(() => undefined);
    return () => {
      off1();
      off2();
    };
  }, [ask]);
  const reply = useCallback(
    async (id: string, answer: AskAnswer) => {
      await ask?.reply(id, answer);
      setQueue((q) => dropAsk(q, id));
    },
    [ask],
  );
  return { current: queue[0] ?? null, waiting: queue.length - 1, reply };
}
