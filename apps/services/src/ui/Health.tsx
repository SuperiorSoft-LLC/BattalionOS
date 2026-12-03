// SPDX-License-Identifier: Apache-2.0
// A service's state as a dot and a chip: one mapping, used by the cards, the service page and the phone list.
import { Chip, StatusDot, type StatusKind, type Tone } from "../../vendor/kit";
import type { InstalledService, Progress } from "../types";

export interface HealthLook {
  text: string;
  tone: Tone;
  dot: StatusKind;
  pulse: boolean;
}

export function healthLook(s: Pick<InstalledService, "state" | "health">, running?: Progress): HealthLook {
  if (running) return { text: running.text, tone: "blue", dot: "idle", pulse: true };
  switch (s.state) {
    case "failed":
      return { text: "Failed", tone: "red", dot: "error", pulse: false };
    case "stopped":
      return { text: "Stopped", tone: "neutral", dot: "waiting", pulse: false };
    case "starting":
      return { text: "Starting", tone: "blue", dot: "idle", pulse: true };
    case "updating":
      return { text: "Updating", tone: "blue", dot: "idle", pulse: true };
    case "running":
      return s.health === "unhealthy"
        ? { text: "Unhealthy", tone: "amber", dot: "needs-input", pulse: false }
        : s.health === "starting"
          ? { text: "Starting", tone: "blue", dot: "idle", pulse: true }
          : { text: s.health === "healthy" ? "Healthy" : "Running", tone: "green", dot: "done", pulse: false };
  }
}

export function HealthChip({ s, running }: { s: Pick<InstalledService, "state" | "health">; running?: Progress }) {
  const l = healthLook(s, running);
  return (
    <Chip tone={l.tone}>
      <StatusDot status={l.dot} pulse={l.pulse} className="size-1.5" />
      <span className="max-w-[16rem] truncate">{l.text}</span>
    </Chip>
  );
}
