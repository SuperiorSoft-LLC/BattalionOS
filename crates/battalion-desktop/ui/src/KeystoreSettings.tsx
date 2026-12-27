// SPDX-License-Identifier: MPL-2.0
// CM-UI3: the Keystore section of Settings: its state, Lock now / Unlock / Create, the idle lock (`keystore.lockAfterMs`) and the lock
// when Windows locks (`keystore.lockOnOsLock`). Values come from the host's status and are saved through `os_keystore_settings`.
// Also the lock indicator of the taskbar (LockButton), which reads the same state.
import { Lock, LockOpen, ShieldPlus } from "lucide-react";
import { useState } from "react";
import { Button, Chip, Field, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from "../kit";
import { lockAfterLabel, lockAfterOptions, lockLabel, lockState } from "./keystore";
import type { Keystore } from "./useKeystore";

/** `osLock`: the host has an OS session lock (`osLock` in os_platform features; WEB-FIX-10): else no "lock when Windows locks". */
export function KeystoreSettings({ ks, osLock = true }: { ks: Keystore; osLock?: boolean }) {
  const [error, setError] = useState<string | null>(null);
  const s = ks.status;
  const st = lockState(s);
  const run = (p: Promise<unknown>) => void p.then(() => setError(null), (e) => setError(String(e)));
  if (!s) return <p className="text-sm text-muted-foreground" role="status">Reading…</p>;
  return (
    <div className="flex flex-col gap-4" aria-label="Keystore" data-keystore-settings={st}>
      <div className="flex flex-wrap items-center gap-2">
        <Chip tone={st === "unlocked" ? "green" : st === "locked" ? "amber" : "neutral"}>{st === "unlocked" ? (s.stayOpen ? "Unlocked, staying open" : "Unlocked") : st === "locked" ? "Locked" : "Not created"}</Chip>
        {st === "unlocked" && (
          <Button size="sm" variant="outline" onClick={() => run(ks.lockNow())} data-keystore-lock-now>
            <Lock /> Lock now
          </Button>
        )}
        {st === "locked" && (
          <Button size="sm" variant="outline" onClick={() => ks.open("unlock")}>
            <LockOpen /> Unlock
          </Button>
        )}
        {st === "none" && (
          <Button size="sm" onClick={() => ks.open("create")}>
            <ShieldPlus /> Create passphrase
          </Button>
        )}
      </div>
      <Field id="ks-lock-after" label="Lock after" hint="The keystore locks itself when no key was used for this long.">
        <Select value={String(s.lockAfterMs)} onValueChange={(v) => Number(v) !== s.lockAfterMs && run(ks.saveSettings({ lockAfterMs: Number(v) }))}>
          <SelectTrigger id="ks-lock-after" size="sm" aria-label="Lock after" className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {lockAfterOptions(s.lockAfterMs).map((ms) => (
              <SelectItem key={ms} value={String(ms)}>
                {lockAfterLabel(ms)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {osLock && <Field id="ks-os-lock" label="Lock when Windows locks" hint="Win+L, the screen lock and switching user lock the keystore too.">
        <div className="flex items-center gap-2">
          <Switch id="ks-os-lock" checked={s.lockOnOsLock !== false} onCheckedChange={(on) => run(ks.saveSettings({ lockOnOsLock: on }))} aria-label="Lock when Windows locks" />
          <span className="text-sm">{s.lockOnOsLock !== false ? "On" : "Off"}</span>
        </div>
      </Field>}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}

/** The taskbar's lock indicator: the state as an icon; a click locks (unlocked), unlocks (locked) or creates (none). */
export function LockButton({ ks, phone = false, osLock = true }: { ks: Keystore; phone?: boolean; osLock?: boolean }) {
  const st = lockState(ks.status);
  if (!ks.available) return null;
  const label = lockLabel(ks.status, osLock);
  const click = () => (st === "unlocked" ? void ks.lockNow().catch(() => {}) : ks.open(st === "none" ? "create" : "unlock"));
  return (
    <Button variant="ghost" size={phone ? "icon-lg" : "icon"} className={`shrink-0 ${st === "unlocked" ? "text-ok" : st === "locked" ? "text-warn" : "text-muted-foreground"}`} aria-label={label} title={label} onClick={click} data-keystore-indicator={st}>
      {st === "unlocked" ? <LockOpen /> : st === "locked" ? <Lock /> : <ShieldPlus />}
    </Button>
  );
}
