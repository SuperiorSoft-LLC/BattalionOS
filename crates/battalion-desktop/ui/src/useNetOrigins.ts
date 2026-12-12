// SPDX-License-Identifier: MPL-2.0
// OS-GAP-NET-1: the queue of origin prompts (`os://net-origin-request`), oldest first. Answering one tells the host
// (`os_net_origin_answer`); a prompt the host gave up on (`os://net-origin-answered`, its wait timed out) leaves the queue.
import { useCallback, useEffect, useState } from "react";
import { addRequest, dropRequest } from "./netOrigin";
import type { NetApi, NetOriginRequest } from "./os";

export function useNetOrigins(net: NetApi | undefined) {
  const [queue, setQueue] = useState<NetOriginRequest[]>([]);
  useEffect(() => {
    if (!net) return;
    const off1 = net.onRequest((r) => setQueue((q) => addRequest(q, r)));
    const off2 = net.onAnswered((rid) => setQueue((q) => dropRequest(q, rid)));
    return () => {
      off1();
      off2();
    };
  }, [net]);
  const answer = useCallback(
    async (rid: string, allow: boolean) => {
      try {
        await net?.answer(rid, allow);
      } finally {
        setQueue((q) => dropRequest(q, rid));
      }
    },
    [net],
  );
  return { current: queue[0] ?? null, waiting: queue.length, answer };
}
