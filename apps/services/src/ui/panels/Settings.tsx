// SPDX-License-Identifier: Apache-2.0
// Settings: the service's env and `ask` secrets. Only changed fields go into the plan; "Save…" opens the plan sheet (a signed
// `configure` that recreates the container). A secret is never shown: it reads "Stored" or "Not set", and typing replaces it.
import { Settings2 } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import { Button, Chip, EmptyState, Field, Input, PanelCard } from "../../../vendor/kit";
import type { Model } from "../../store";
import type { InstalledService, Setting } from "../../types";
import type { Actions } from "../../useServices";

/** The settings the person changed (a secret counts only when something was typed). */
export function changedSettings(settings: Setting[], draft: Record<string, string>): Record<string, string> {
  const out: Record<string, string> = {};
  for (const st of settings) {
    const v = draft[st.key];
    if (v === undefined) continue;
    if (st.secret ? v.length > 0 : v !== st.value) out[st.key] = v;
  }
  return out;
}

export function SettingsPanel({ s, m, a }: { s: InstalledService; m: Model; a: Actions }) {
  const [draft, setDraft] = useState<Record<string, string>>({});
  const id = useId();
  // A new version of the service's settings (saved here or elsewhere) starts a fresh draft.
  const sig = s.settings.map((x) => `${x.key}=${x.value}:${x.set ?? ""}`).join("|");
  useEffect(() => setDraft({}), [sig]);
  const changed = useMemo(() => changedSettings(s.settings, draft), [s.settings, draft]);
  const n = Object.keys(changed).length;
  if (!s.settings.length) return <EmptyState icon={<Settings2 className="size-6" />} title="Nothing to set" hint={`${s.name} runs with the settings its publisher chose.`} />;
  return (
    <PanelCard title="Settings">
      <form
        className="flex flex-col gap-4"
        onSubmit={(e) => {
          e.preventDefault();
          if (n) a.plan({ op: "configure", target: m.target!, service: s.id, settings: changed });
        }}
      >
        {s.settings.map((st) => (
          <Field key={st.key} id={`${id}-${st.key}`} label={st.label} hint={st.hint}>
            <div className="flex max-w-md items-center gap-2">
              <Input
                id={`${id}-${st.key}`}
                type={st.secret ? "password" : "text"}
                autoComplete={st.secret ? "new-password" : "off"}
                placeholder={st.secret ? (st.set ? "Stored: type to replace" : "Not set") : undefined}
                value={draft[st.key] ?? (st.secret ? "" : st.value)}
                onChange={(e) => setDraft((d) => ({ ...d, [st.key]: e.target.value }))}
              />
              {st.secret && <Chip tone={st.set ? "green" : "neutral"}>{st.set ? "Stored" : "Not set"}</Chip>}
            </div>
          </Field>
        ))}
        <div className="flex items-center gap-2">
          <Button type="submit" size="sm" disabled={!n || Boolean(m.running[s.id])}>
            Save…
          </Button>
          {n > 0 && (
            <Button type="button" size="sm" variant="ghost" onClick={() => setDraft({})}>
              Discard
            </Button>
          )}
          <span className="text-xs text-muted-foreground">{n ? `${n} change${n === 1 ? "" : "s"}. Saving restarts ${s.name}.` : "Saving restarts the service with the new settings."}</span>
        </div>
      </form>
    </PanelCard>
  );
}
