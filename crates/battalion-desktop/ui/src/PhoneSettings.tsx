// SPDX-License-Identifier: MPL-2.0
// AND-6: BattalionOS Settings on a phone. One setting so far: how many apps may be open at once (each open app holds one of the
// phone's process slots; opening one more closes the one used longest ago). The host owns the value (shared prefs `bos_slots`).
// FS-API-1: on the desktop the same dialog shows the OS root folder (apps with `files.read` reach only what is under it; the
// `fs.root` setting in os.json moves it).
// PCREPO-3: on the desktop, "Your phone" shares My apps with paired phones.
// OPEN-WITH-1: on the desktop it also lists the default app per file type ("always use this app"), each with Forget.
// OS-BIN-1: on the desktop, the Path section (the BattalionOS Path, its tools, the person's folders, outside terminals).
// CM-UI3: the Keystore section (lock state, Lock now, the idle lock, lock when Windows locks) when the host has a vault.
import { PcRepoSettings } from "./PcRepoSettings";
import { SyncSettings } from "./SyncSettings";
import type { SyncApi } from "./sync";
import { KeystoreSettings } from "./KeystoreSettings";
import { SigningKeysSettings } from "./SigningKeysSettings";
import { ActionRulesSettings, type ActionRulesApi } from "./ActionRulesSettings";
import type { SigningKeysApi } from "./signingKeys";
import { NetGrantsSettings } from "./NetGrantsSettings";
import { SystemSettings } from "./SystemSettings";
import { BrowserAccessSettings } from "./BrowserAccessSettings";
import { UsersSettings } from "./UsersSettings";
import { PeersSettings } from "./PeersSettings";
import type { PeersApi } from "./peers";
import type { UsersApi } from "./users";
import { PathSettings } from "./PathSettings";
import type { PathApi } from "./path";
import { PrivateFolders } from "./PrivateFoldersSettings";
import { PRIVATE_TITLE, type PrivateFoldersApi } from "./privateFolders";
import type { BrowserAccessApi, NetApi, TelemetryApi } from "./os";
import type { Keystore } from "./useKeystore";
import type { PcRepoApi } from "./pcRepo";
import { AppDialog, Button, Field, RefusalBanner, ToggleGroup, ToggleGroupItem, type BannerTone } from "../kit";

/** "Check for OS updates" and its answer: the shell's own notice is behind this window (BUG-HUNT-2). */
export function OsUpdateSection({ onCheckOs, notice, onDismiss }: { onCheckOs: () => void; notice: { text: string; tone: BannerTone } | null; onDismiss: () => void }) {
  return (
    <section className="flex flex-col gap-3 border-b pb-4" data-settings-os-update>
      <h3 className="text-sm font-semibold">BattalionOS</h3>
      <div><Button size="sm" variant="outline" onClick={onCheckOs}>Check for OS updates</Button></div>
      <RefusalBanner text={notice?.text ?? null} tone={notice?.tone} onDismiss={onDismiss} />
    </section>
  );
}

export function PhoneSettings({ open, onOpenChange, limit, setInUse, phone = true, filesRoot, defaultApps, forgetDefault, pcRepo, sync, keystore, osLock, net, path, onCheckOs, notice = null, onNoticeDismiss = () => {}, users, peers, telemetry, browserAccess, signingKeys, privateFolders, actionRules }: { /** ALWAYS-ALLOW-1: the Always allowed section (desktop). */ actionRules?: ActionRulesApi; /** FS-PRIVATE-1: the folders apps can't see (not on a phone). */ privateFolders?: PrivateFoldersApi; /** KEYS-UI-1: the Signing keys section (the desktop window only). */ signingKeys?: SigningKeysApi; /** PAIR-4: the Paired computers section (desktop, browser and phone). */ peers?: PeersApi; /** UNIFY-WEB-1: the Browser access section (desktop only). */ browserAccess?: BrowserAccessApi; /** WEB-FIX-10: the host has an OS session lock (os_platform `osLock`). */ osLock?: boolean; /** WEB-7: the System section (desktop and web). */ telemetry?: TelemetryApi; /** UR-8: the Users section (desktop only). */ users?: UsersApi; /** COLL-SYNC-7: the Sync section. */ sync?: SyncApi; /** OS-BIN-1: the Path section (desktop only). */ path?: PathApi; /** PHONE-UPDATE-SAFE-1: "Check for OS updates" (the host's own check, never through the Armory app). */ onCheckOs?: () => void; /** BUG-HUNT-2: the shell's one-line notice, shown here while Settings covers it. */ notice?: { text: string; tone: BannerTone } | null; onNoticeDismiss?: () => void; /** CM-UI3: the Keystore section (when the host has a vault). */ keystore?: Keystore; /** OS-GAP-NET-1: the Connections section (origins apps were allowed). */ net?: NetApi; open: boolean; onOpenChange: (open: boolean) => void; limit: { inUse: number; max: number } | null; setInUse: (n: number) => void; phone?: boolean; filesRoot?: string | null; defaultApps?: Record<string, string> | null; forgetDefault?: (ext: string) => void; pcRepo?: PcRepoApi }) {
  return (
    <AppDialog open={open} onOpenChange={onOpenChange} title="Settings">
      {onCheckOs && <OsUpdateSection onCheckOs={onCheckOs} notice={notice} onDismiss={onNoticeDismiss} />}
      {keystore?.available && (
        <section className="flex flex-col gap-3 border-b pb-4">
          <h3 className="text-sm font-semibold">Keystore</h3>
          <KeystoreSettings ks={keystore} osLock={osLock} />
        </section>
      )}
      {signingKeys && keystore?.available && (
        <section className="flex flex-col gap-3 border-b pb-4" data-settings-signing-keys>
          <h3 className="text-sm font-semibold">Signing keys</h3>
          <SigningKeysSettings api={signingKeys} ks={keystore} />
        </section>
      )}
      {actionRules && (
        <section className="flex flex-col gap-3 border-b pb-4" data-settings-action-rules>
          <h3 className="text-sm font-semibold">Always allowed</h3>
          <ActionRulesSettings api={actionRules} />
        </section>
      )}
      {users && (
        <section className="flex flex-col gap-3 border-b pb-4" data-settings-users>
          <h3 className="text-sm font-semibold">Users</h3>
          <UsersSettings api={users} />
        </section>
      )}
      {peers && (
        <section className="flex flex-col gap-3 border-b pb-4" data-settings-peers>
          <h3 className="text-sm font-semibold">Paired computers</h3>
          <PeersSettings api={peers} />
        </section>
      )}
      {net && (
        <section className="flex flex-col gap-3 border-b pb-4">
          <h3 className="text-sm font-semibold">Connections</h3>
          <NetGrantsSettings net={net} />
        </section>
      )}
      {telemetry && (
        <section className="flex flex-col gap-3 border-b pb-4" data-settings-system>
          <h3 className="text-sm font-semibold">System</h3>
          <SystemSettings api={telemetry} />
        </section>
      )}
      {browserAccess && (
        <section className="flex flex-col gap-3 border-b pb-4" data-settings-browser-access>
          <h3 className="text-sm font-semibold">Browser access</h3>
          <BrowserAccessSettings api={browserAccess} />
        </section>
      )}
      {path && (
        <section className="flex flex-col gap-3 border-b pb-4" data-settings-path>
          <h3 className="text-sm font-semibold">Path</h3>
          <PathSettings api={path} />
        </section>
      )}
      {sync && (
        <section aria-label="Sync" className="flex flex-col gap-2">
          <h3 className="text-sm font-medium">Sync</h3>
          <SyncSettings api={sync} />
        </section>
      )}
      {pcRepo && (
        <section className="flex flex-col gap-3 border-b pb-4">
          <h3 className="text-sm font-semibold">Your phone</h3>
          <PcRepoSettings api={pcRepo} />
        </section>
      )}
      {defaultApps !== undefined && (
        <Field id="default-apps" label="Default apps" hint="The app that opens each kind of file without asking. Forget one to be asked again.">
          <div id="default-apps" className="flex flex-col gap-1" role="list">
            {defaultApps === null ? (
              <p className="text-sm text-muted-foreground" role="status">Reading…</p>
            ) : Object.keys(defaultApps).length === 0 ? (
              <p className="text-sm text-muted-foreground">None yet.</p>
            ) : (
              Object.entries(defaultApps).map(([ext, app]) => (
                <div key={ext} role="listitem" className="flex items-center justify-between gap-2 text-sm">
                  <span>.{ext}: {app}</span>
                  <Button size="sm" variant="outline" onClick={() => forgetDefault?.(ext)}>Forget</Button>
                </div>
              ))
            )}
          </div>
        </Field>
      )}
      {filesRoot !== undefined && (
        <Field id="files-root" label="Files root folder" hint="Apps with the files permission reach only what is in this folder. It cannot be changed here yet.">
          <p id="files-root" className="text-sm break-all" role="status">{filesRoot ?? "Reading…"}</p>
        </Field>
      )}
      {privateFolders && (
        <section className="flex flex-col gap-3 border-t pt-4" aria-label={PRIVATE_TITLE} data-settings-private-folders>
          <h3 className="text-sm font-semibold">{PRIVATE_TITLE}</h3>
          <PrivateFolders api={privateFolders} />
        </section>
      )}
      {!phone ? null : limit ? (
        <Field id="apps-open" label="Apps open at once" hint="When more apps are opened, the one used longest ago is closed. Fewer saves memory.">
          <ToggleGroup id="apps-open" type="single" variant="outline" value={String(limit.inUse)} onValueChange={(v) => v && setInUse(Number(v))} aria-label="Apps open at once">
            {Array.from({ length: limit.max }, (_, i) => String(i + 1)).map((n) => (
              <ToggleGroupItem key={n} value={n} className="min-w-11 data-[state=on]:bg-primary data-[state=on]:text-primary-foreground" aria-label={`${n} at once`}>{n}</ToggleGroupItem>
            ))}
          </ToggleGroup>
        </Field>
      ) : (
        <p className="text-sm text-muted-foreground" role="status">Reading the settings…</p>
      )}
    </AppDialog>
  );
}
