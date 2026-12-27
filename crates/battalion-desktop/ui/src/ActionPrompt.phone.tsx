// SPDX-License-Identifier: MPL-2.0
// CM-UI2: the phone sibling of ActionPrompt.tsx: the same body (app, agent, plan or arguments) in the one modal, with Decline and
// Allow as two full-width thumb-sized buttons side by side, and the body scrolling inside the screen.
import { AppDialog } from "../kit";
import { ActionButtons, ActionPromptBody, useActionAnswer, type ActionPromptProps } from "./ActionPrompt";
import { actionTitle } from "./actions";

export function ActionPromptPhone({ offer, answer, later }: ActionPromptProps) {
  const { busy, error, click, clearError } = useActionAnswer(answer);
  return (
    <AppDialog
      open
      noEscape
      onOpenChange={(open) => !open && !busy && later()}
      title={actionTitle(offer)}
      description="An agent asks an app to change something"
      footer={<ActionButtons offer={offer} busy={busy} click={click} className="grid w-full auto-cols-fr grid-flow-col gap-2 [&>button]:h-11" />}
    >
      <div className="max-h-[60dvh] overflow-y-auto" data-action-phone>
        <ActionPromptBody offer={offer} error={error} clearError={clearError} />
      </div>
    </AppDialog>
  );
}
