// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// REF-UI-4: the one confirm block: an inline card that asks before an action, with the action button and Cancel.
// It sits in the row it asks about (not a modal: the modal is AppDialog), so the row's context stays in view.
import type { ReactNode } from "react";
import { Button } from "../components/button";

export function ConfirmBlock({
  label,
  text,
  confirm,
  onConfirm,
  onCancel,
  destructive,
}: {
  /** The alertdialog's accessible name. */
  label: string;
  text: ReactNode;
  /** The action button's words ("Remove"). */
  confirm: string;
  onConfirm: () => void;
  onCancel: () => void;
  destructive?: boolean;
}) {
  return (
    <div role="alertdialog" aria-label={label} className="flex flex-col gap-2 rounded-lg border bg-card p-3 text-sm">
      <span>{text}</span>
      <div className="flex gap-2">
        <Button size="sm" variant={destructive ? "destructive" : "default"} onClick={onConfirm}>
          {confirm}
        </Button>
        <Button size="sm" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </div>
  );
}
