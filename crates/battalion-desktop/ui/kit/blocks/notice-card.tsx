// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// REF-UI-2: the one notice card the shell shows above the desktop (close, first-run, OS-ready): a line of text and its actions.
// Whether a dismissed card comes back is the caller's state; this block only draws it.
import type { ReactNode } from "react";
import { cn } from "../lib/utils";

export function NoticeCard({
  text,
  actions,
  role = "status",
  label,
  stacked,
  className,
  ...data
}: {
  text: ReactNode;
  actions: ReactNode;
  /** "alertdialog" for a card that asks before the shell acts (the close notice). */
  role?: "status" | "alertdialog";
  label?: string;
  /** The actions go under the text instead of beside it. */
  stacked?: boolean;
  className?: string;
} & { [k: `data-${string}`]: string | boolean | undefined }) {
  return (
    <div
      role={role}
      aria-label={label}
      className={cn("mx-3 mt-2 flex gap-2 rounded-lg border bg-card", stacked ? "flex-col p-3" : "items-center px-3 py-2", className)}
      {...data}
    >
      <p className={cn("text-sm", !stacked && "flex-1")}>{text}</p>
      <div className="flex gap-2">{actions}</div>
    </div>
  );
}
