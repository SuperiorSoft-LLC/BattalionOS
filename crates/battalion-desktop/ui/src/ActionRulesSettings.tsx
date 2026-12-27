// SPDX-License-Identifier: MPL-2.0
// ALWAYS-ALLOW-1: the "Always allowed" section of Settings: the standing rules the person made with "Always allow" on an app-action
// prompt, one line each in plain words, and Remove. The next request of that agent for that action asks again.
import { useCallback, useEffect, useState } from "react";
import { Button } from "../kit";
import type { ActionRule } from "./os";

export type ActionRulesApi = { list: () => Promise<ActionRule[]>; remove: (agent: string, id: string, action: string) => Promise<unknown> };

/** One rule as a sentence: "<agent> may <title> in <app> without asking." */
export const ruleText = (r: ActionRule): string => `${r.agent} may ${r.title} in ${r.name} without asking.`;

export function ActionRulesSettings({ api }: { api: ActionRulesApi }) {
  const [rules, setRules] = useState<ActionRule[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => api.list().then(setRules, (e) => setError(String(e))), [api]);
  useEffect(() => {
    void load();
  }, [load]);
  const remove = (r: ActionRule) => api.remove(r.agent, r.id, r.action).then(load, (e) => setError(String(e)));
  if (rules === null) return error ? <p className="text-sm text-destructive">{error}</p> : null;
  return (
    <div className="flex flex-col gap-2 text-sm" data-action-rules>
      {rules.length === 0 ? (
        <p className="text-muted-foreground">Nothing is always allowed. Press Always allow on a request to add one.</p>
      ) : (
        rules.map((r) => (
          <div key={`${r.agent}|${r.id}|${r.action}`} className="flex items-center justify-between gap-3 rounded-lg border bg-card p-3" data-action-rule>
            <span className="min-w-0 break-words">{ruleText(r)}</span>
            <Button size="sm" variant="outline" onClick={() => void remove(r)} data-action-rule-remove>
              Remove
            </Button>
          </div>
        ))
      )}
      {error && <p className="text-destructive">{error}</p>}
    </div>
  );
}
