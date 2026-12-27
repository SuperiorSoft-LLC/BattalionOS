// SPDX-License-Identifier: MPL-2.0
// BUG-HUNT-2: the desktop in a browser keeps its windows while its server is away (a restart, a stop, the network), and calls made
// meanwhile wait. Nothing said so: a button did nothing and a list read "Loading…". This tells the person, after a moment (a blip is
// not worth a word), until the connection is back. A host that is its own server has neither event, and shows nothing.
import { useEffect, useState } from "react";

/** How long the connection is away before the person is told. */
export const CONNECTION_WAIT_MS = 1500;
export const CONNECTION_LOST_TEXT = "The connection to this BattalionOS is lost. Trying again… Your windows stay open, and what you do now waits until it is back.";

export interface ConnectionEvents {
  onLost?(cb: () => void): () => void;
  onReconnect?(cb: () => void): () => void;
}
interface Clock {
  set(f: () => void, ms: number): number;
  clear(id: number): void;
}
const clockOf: Clock = { set: (f, ms) => setTimeout(f, ms) as unknown as number, clear: (id) => clearTimeout(id) };

/** Calls `show(true)` once the connection has been away for a moment and `show(false)` when it is back; returns the unsubscribe. */
export function watchConnection(os: ConnectionEvents, show: (lost: boolean) => void, clock: Clock = clockOf): () => void {
  let timer: number | null = null;
  const stop = () => {
    if (timer !== null) clock.clear(timer);
    timer = null;
  };
  const offLost = os.onLost?.(() => {
    stop();
    timer = clock.set(() => show(true), CONNECTION_WAIT_MS);
  });
  const offBack = os.onReconnect?.(() => {
    stop();
    show(false);
  });
  return () => {
    stop();
    offLost?.();
    offBack?.();
  };
}

export function useConnectionLost(os: ConnectionEvents): boolean {
  const [lost, setLost] = useState(false);
  useEffect(() => watchConnection(os, setLost), [os]);
  return lost;
}
