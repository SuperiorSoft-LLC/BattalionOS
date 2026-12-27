// SPDX-License-Identifier: MPL-2.0
// The one place the shell talks to the host: the frozen os_* commands (docs/commands.md) and events. Nothing else invokes.
// WEB-4: the host is Tauri (`hostOs`) or a browser's WebSocket to bos-server (`createWebOs`); this file is the only one that knows
// which, and the only one that reads `__TAURI__`. Every screen sees the same `Os`.
import type { SigningKey, SigningKeysApi, SignRequest } from "./signingKeys";
import { inFrame, OPEN_WAIT_MS, within } from "./remoteReady";
import { CallError, createWebAuth, createWebTransport } from "./webTransport";
import { privateFoldersApi, type PrivateFoldersApi } from "./privateFolders";
import { createFilesApi, pickerHost } from "./webFiles";
export type AppStateName = "absent" | "downloading" | "verifying" | "installed" | "initialising" | "stopped" | "starting" | "running" | "stopping" | "updating" | "failed" | "removing";
/** AUTO-UPDATE-1: this device's "Install updates automatically" choice. Quiet hours are local hours 0..23 (`null` = none). */
export interface AutoUpdateInfo {
  os: boolean;
  apps: boolean;
  quietStart: number | null;
  quietEnd: number | null;
  idleOnly: boolean;
  /** False in a sandbox or test home: the OS never installs a build by itself there unless a test installer stands in. */
  realHome: boolean;
}

export interface InstalledApp {
  id: string;
  version: string;
  state: AppStateName;
  channel: string;
  /** OS-CLI-ONLY-1: tools only (no window, no process): listed in the Armory and Settings > Path, with nothing to open. */
  toolOnly?: boolean;
  /** From the installed manifest; the shell falls back to a label made of the id. */
  name?: string | null;
  /** A data URL of the manifest icon. */
  icon?: string | null;
  /** The newer version the last feed read offered. */
  available?: string | null;
  /** The version a rollback goes back to. */
  previous?: string | null;
  /** The badge the running app put on itself (`os_badge`), or null. */
  badge?: string | null;
  /** UPDATE-LIVE-1: "Later" was chosen for this version; it applies by itself at the next start or idle moment. */
  pendingUpdate?: string | null;
  /** ARMORY-CHANNEL-SWITCH: the channels the app's catalog entry lists (cached catalog; empty when unknown). */
  channels?: string[];
  /** The version the app's channel offers (cached feed, newer or not); null when the channel has no build yet. */
  channelVersion?: string | null;
  /** ARMORY-LOCAL-2: installed from a folder on this machine (marked "Local"; "Reinstall from folder" picks `path` again). */
  local?: { path: string; signing: Signing } | null;
  /** PERSONAL-APPS-1: a personal app (an agent built it for this person; private, never published): who made it, the local repo. */
  personal?: { agent: string; repo: string } | null;
  /** BOS-ARMORY-APP-1: the app holds `armory.manage` (the Armory, signed by the OS key): "Open Armory" opens it, its icon has the mark. */
  manager?: boolean;
  /** ARMORY-PC-1: the Armory app also holds `armory.pc`: it serves Your PC, so the shell hands it the pairing links, package files and PC notices. */
  armoryPc?: boolean;
}
/** PERSONAL-APPS-1: what the approval prompt of a personal app shows (`os_personal_requests`). */
export interface PersonalOffer { rid: string; id: string; name: string; version: string; builtVersion: string; agent: string; permissions: string[]; kind: "new" | "update"; from?: string | null; previousAgent?: string | null; summary?: string | null; icon?: string | null; sha256: string; /** OS-ENV-1: `exports.env` (name -> path in its data folder). */ envExports?: Record<string, string>; /** COLL-SYNC-2: titles of its declared collections. */ uses?: string[] }
/** COLL-SYNC-4: a paired phone's request to sync a collection, waiting for the person (`os_pc_collection_requests`). */
export interface CollectionRequest { rid: string; deviceId: string; deviceName: string; slug: string; title: string; appId: string; records: number; at: number; /** "<device> wants to sync your <title> (N records)". */ prompt: string }
/** COLL-SYNC-4: a collection request was answered (`os://collection-answered`), on a phone or here. */
export interface CollectionAnswered { deviceId: string; slug: string; state: string; by: string }
/** CAL-AGENT-1: a write action an agent asked an app for, waiting for the person (`os_action_requests`): the exact arguments. */
export interface ActionOffer {
  rid: string; id: string; name: string; icon?: string | null; action: string; title: string; write: boolean; agent: string; args: unknown;
  /** CM-UI2: the app's read action that answers this write's plan; with no `preview` and no `previewError` yet, the plan is coming. */
  previewAction?: string | null;
  /** CM-UI2: the plan the app answered (a PlanPreview, as the app sent it: read it through actions.ts `planOf`). */
  preview?: unknown;
  /** CM-UI2: why the app could not answer the plan. */
  previewError?: string | null;
  /** ALWAYS-ALLOW-1: the OS lets a standing rule cover this action (the prompt may offer "Always allow"). */
  alwaysOk?: boolean;
}
/** ALWAYS-ALLOW-1: one standing rule made with "Always allow": this agent, this app, this action. */
export interface ActionRule { agent: string; id: string; action: string; name: string; title: string; target?: string; at: number }
/** CAL-AGENT-1: the answer to an action prompt (`os_action_answer`): `waiting` = handed to the app, `declined` = never asked. */
export interface ActionAnswer { rid: string; state: string; id?: string | null; message: string }
/** PERSONAL-APPS-1: the answer to a prompt (`os_personal_answer`). */
export interface PersonalAnswer { rid: string; state: "approved" | "declined" | "failed"; id?: string | null; version?: string | null; from?: string | null; message: string }
/** ARMORY-LOCAL-2: how a folder package was signed. */
export type Signing = "trusted" | "ownKey" | "unsigned";
/** ARMORY-LOCAL-2: what `os_install_from_folder` answers. A `confirm` waits for the person; call again with `path` and the flag. */
export type FolderResult =
  | { ok: true; id: string; version: string; from?: string | null; signing: Signing }
  | { cancelled: true }
  | { confirm: "unsigned" | "replacesCatalog"; message: string; path: string }
  | ({ path: string } & SourceAsk);
export interface FolderRequest { path?: string; file?: boolean; allowUnsigned?: boolean; replaceCatalog?: boolean; accept?: SourceAccept }
/** TRUST-1: an app not signed by BattalionOS's own key (another repo or key, or none) is never refused for that alone: the host
 *  answers this and changes nothing. "Accept" calls again with `accept`; the host remembers that app under that key. */
export interface SourceAsk { confirm: "differentSource"; id: string; source: string; fingerprint: string; /** Privileged permissions the message names in plain words. */ powers: string[]; message: string }
/** TRUST-1: the person's "Accept" sent back with the call it answers (`id`: a folder install's app). */
export interface SourceAccept { id?: string; source: string; fingerprint: string; powers?: string[] }
const sourceAsk = (r: unknown): SourceAsk | undefined => (r && (r as { confirm?: unknown }).confirm === "differentSource" ? (r as SourceAsk) : undefined);
/** UPDATE-LIVE-1: what `os_update_app` answers when the running app did not get ready in time (the new version stays staged). */
export interface NotReady { notReady: true; version: string; reason: string; etaMs?: number | null }
export interface CatalogEntry { id: string; source: string; compatible: boolean; name?: string | null; publisher?: string | null; summary?: string | null; icon?: string | null; version?: string | null; unavailable?: string | null; /** LOCAL-REPO-1: from a local repo on this machine. */ fromLocalRepo?: boolean; label?: string | null; /** PCREPO-4: from a paired PC ("Your PC"). */ fromPc?: boolean; /** DEV-INSTALL-1: a test app from one of that PC's local repos: the fingerprint of its own publisher key. */ testKey?: string | null }
/** LOCAL-REPO-1: a private local app repo (`os_local_repos`). `registered` = listed in os.json, managed there. */
export interface LocalRepo { name: string; path: string; registered: boolean; /** ARMORY-LOCAL-2: a folder kept elsewhere; removing it removes only the link. */ linked?: boolean }
/** KEY-MISMATCH-UPDATE-1: a source that offers an installed app under ANOTHER publisher key than the one pinned at install. Never an
 *  update: "Test version X from <source>" / "Switch to <source>", after a confirm that shows `fingerprint`. */
export interface SourceSwitch { source: string; fromLocalRepo: boolean; channel: string; version?: string | null; newer: boolean; sameKey: boolean; fingerprint?: string | null; unavailable?: string | null }
export interface Catalog { apps: CatalogEntry[]; rejected: unknown[]; sourceErrors: string[]; fromCache: boolean; /** PCREPO-4: each paired PC as last seen. */ pc?: PcListing[]; /** KEY-MISMATCH-UPDATE-1: per installed app id. */ switches?: Record<string, SourceSwitch[]> }
/** AND-3b: where the page's files are, when the host serves them itself by request interception (Android; absent on the desktop). */
export interface PageFiles { root: string; pageDir: string; csp: string }
/** WEB-5: `sandbox` (bos-server with `web.appOrigins: sandbox`) is the frame's `sandbox` attribute; its `origin` is then `"null"`
 *  (an opaque origin: no browser storage, never the shell's). */
export interface AppPage { id: string; version: string; origin: string; url: string; files?: PageFiles; sandbox?: string }
import type { PathApi, PathView } from "./path";
import type { BackupRow, LoginStatus, UserRow, UsersApi } from "./users";
import type { PairOffer, PeerList, PeerOpen, PeerRow, PeersApi } from "./peers";
import { personChanged } from "./switcher";
import { signedIn } from "./waiting";
import type { FirstRunEvent } from "./firstRunNotice";
import { handAndroidApk, type OsUpdateInfo } from "./osUpdate";
import type { Win } from "./store";
import type { ArmoryEvent } from "./frames";
import type { PcRepoApi, PcRepoDevice, PcRepoPairOffer, PcRepoStatus } from "./pcRepo";
import type { ApprovalAudit, PcApprovals, RemoteAnswered } from "./remoteApprove";
import type { KeystoreApi, KeystoreRequest, VaultStatus } from "./keystore";
import type { PcListing, PcSourcesInfo } from "./yourPc";
export type ArmoryOp= "install" | "update" | "rollback" | "remove";
/** `os://armory-progress`: bytes, total and percent only while the stage is `download`. */
export interface ArmoryProgress { id: string; op: ArmoryOp; stage: string; bytes?: number | null; total?: number | null; percent?: number | null; reason?: string | null; etaMs?: number | null }

/** BOS-27: the OS window (no Windows title bar; the shell draws it). Close hides the window; the OS and apps go on. */
export type ResizeEdge = "North" | "South" | "East" | "West" | "NorthEast" | "NorthWest" | "SouthEast" | "SouthWest";
/** OPEN-WITH-1: one app the chooser offers for a file. */
export interface OpenWithCandidate { id: string; name: string; label: string }
/** OPEN-WITH-1: what an open did: the app it went to (`opened`, null when the person cancelled), or the chooser to show. */
export type OpenWithResult = { opened: string | null; path: string } | { choose: OpenWithCandidate[]; path: string; ext: string };

export interface OsWindow {
  minimize(): Promise<void>;
  toggleMaximize(): Promise<void>;
  close(): Promise<void>;
  startDrag(): Promise<void>;
  startResize(edge: ResizeEdge): Promise<void>;
  /** Calls [cb] with the maximized state now and at every change; returns the unsubscribe. */
  onMaximized(cb: (maximized: boolean) => void): () => void;
  /** BOS-LAYOUT-1: logical px the maximized window reaches past the monitor's work area (all 0 when not maximized). Absent: none. */
  workAreaInset?(): Promise<Inset>;
  /** WEB-PARITY-1: false when the shell has no OS window of its own (a browser tab): the OS bar shows no minimize / maximize /
   *  close and the shell no resize edges, since they could do nothing. The app windows inside keep their own bars. Absent: true. */
  controls?: boolean;
}
export interface Inset { top: number; right: number; bottom: number; left: number }

export interface Os {
  window: OsWindow;
  /** WEB-4: the raw command call, for the windows that are not the main shell (native window, terminal, login). */
  invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown>;
  /** WEB-4: the raw event listener; resolves, once it is registered, to the stop function. */
  listen(name: string, cb: (payload: unknown) => void): Promise<() => void>;
  /** WEB-4: this page's window (chrome buttons, drag). */
  currentWindow(): HostWindow;
  /** WEB-4: the platform and the features it refuses; a screen hides a refused feature. */
  platform(): Promise<PlatformInfo>;
  listApps(): Promise<InstalledApp[]>;
  catalog(): Promise<Catalog>;
  /** LOCAL-REPO-1: the local repos and their add / rename / remove. Optional: a host without them shows no Local repos tab. */
  localRepos?(): Promise<LocalRepo[]>;
  addLocalRepo?(name: string): Promise<void>;
  renameLocalRepo?(name: string, newName: string): Promise<void>;
  removeLocalRepo?(name: string): Promise<void>;
  /** ARMORY-LOCAL-2: list a folder kept elsewhere (with catalog.json) as a local repo; no `path` = the folder picker. */
  linkLocalRepo?(name: string, path?: string): Promise<void>;
  /** ARMORY-LOCAL-2 "Install from folder…". */
  installFromFolder?(req: FolderRequest): Promise<FolderResult>;
  /** PCREPO-4: "Your PC": the paired PCs, pairing from the QR text, unpair, and the autoUpdate run. Optional: a host without them shows no Your PC tab. */
  pcSources?(): Promise<PcSourcesInfo>;
  /** PCREPO-5: the host's checks on an untrusted pairing text (deep link, scan), without pairing. */
  pcPairCheck?(payload: string): Promise<{ name: string; endpoints: string[] }>;
  pcPair?(payload: string, deviceName: string): Promise<void>;
  pcUnpair?(id: string): Promise<void>;
  pcAutoUpdate?(): Promise<void>;
  /** DEV-INSTALL-1: "Developer installs" on this device: `on` given sets it; answers the switch. Optional: an older host has none. */
  developerInstalls?(on?: boolean): Promise<boolean>;
  /** PERSONAL-APPS-1: the personal apps waiting for the person's Install / Decline. Optional: a host without them shows no prompt. */
  personalRequests?(): Promise<PersonalOffer[]>;
  /** PERSONAL-APPS-1: the person's click. Only this installs a personal app. */
  personalAnswer?(rid: string, approve: boolean): Promise<PersonalAnswer>;
  /** PERSONAL-APPS-1: an agent asked (`os://personal-request`); returns the unsubscribe. */
  onPersonalRequest?(cb: () => void): () => void;
  /** REMOTE-APPROVE-1: a paired phone answered a prompt (`os://personal-answered`); returns the unsubscribe. */
  onPersonalAnswered?(cb: (e: RemoteAnswered) => void): () => void;
  /** OS-INBOX-1: the reader of agents' requests is stuck or works again (`os://inbox-trouble`); returns the unsubscribe. */
  onInboxTrouble?(cb: (e: { trouble: boolean; message: string }) => void): () => void;
  /** COLL-SYNC-4 (PC): the phones' requests to sync a collection, the click, and the two events. Optional: an older host has none. */
  collectionRequests?(): Promise<CollectionRequest[]>;
  collectionAnswer?(deviceId: string, slug: string, allow: boolean): Promise<{ state: string }>;
  onCollectionRequest?(cb: () => void): () => void;
  onCollectionAnswered?(cb: (e: CollectionAnswered) => void): () => void;
  /** REMOTE-APPROVE-1 (phone): the install requests of the paired PCs, and the signed Approve / Decline. */
  pcApprovals?(): Promise<PcApprovals>;
  pcApprovalAnswer?(pc: string, rid: string, approve: boolean): Promise<{ state: string; approve: boolean; name: string; pcName: string }>;
  /** CAL-AGENT-1: the write actions waiting for the person's Allow / Decline, and the click. Optional: no host, no prompt. */
  actionRequests?(): Promise<ActionOffer[]>;
  actionAnswer?(rid: string, approve: boolean, planGaveUp?: string, always?: boolean): Promise<ActionAnswer>;
  /** ALWAYS-ALLOW-1: the standing rules, and Settings' Remove for one. */
  actionRules?(): Promise<ActionRule[]>;
  actionRuleRemove?(agent: string, id: string, action: string): Promise<{ removed: boolean }>;
  /** CAL-AGENT-1: an agent asked for a write action (`os://action-request`); returns the unsubscribe. */
  onActionRequest?(cb: () => void): () => void;
  /** TRUST-1: resolves with [SourceAsk] when the app comes from another source; `accept` = the person's answer to it. */
  install(id: string, channel?: string, accept?: SourceAccept): Promise<SourceAsk | void>;
  /** Resolves with [NotReady] when the app did not get ready in time; `now` = "Update now". TRUST-1: [SourceAsk] as `install`. */
  update(id: string, now?: boolean, accept?: SourceAccept): Promise<NotReady | SourceAsk | void>;
  /** "Later": the update applies by itself at the app's next start or idle moment. */
  updateLater(id: string): Promise<void>;
  /** ARMORY-CHANNEL-SWITCH: move an installed app to another listed channel. Installs nothing; an update still never downgrades. */
  setChannel(id: string, channel: string): Promise<void>;
  /** KEY-MISMATCH-UPDATE-1: install the version `source` offers and pin its publisher key (`fingerprint` = the one the person confirmed). Data is kept. */
  switchSource?(id: string, source: string, fingerprint: string): Promise<void>;
  /** An app was updated (`os://app-updated`); returns the unsubscribe. */
  onAppUpdated(cb: (id: string) => void): () => void;
  remove(id: string): Promise<void>;
  rollback(id: string): Promise<void>;
  startApp(id: string): Promise<void>;
  /** BOS-EXIT-TASKBAR-1: end one app (`os_stop_app`): its process stops (its `stop`, the timeout, then its job) and the host drops
   *  its windows. BOS-EXIT-TASKBAR-2: closing the app's main window does the same in the host (Exit); minimizing never does. */
  stopApp(id: string): Promise<void>;
  /** `os_open_app_window`: opens the app inside this window (the host checks it, then emits `os://app-open`, heard by `onOpen`). */
  openAppWindow(id: string): Promise<void>;
  /** The page of an app for its frame: the origin it has and its entry url (`os_app_page`). */
  appPage(id: string): Promise<AppPage>;
  appStatus(id: string): Promise<unknown>;
  appHealth(id: string): Promise<unknown>;
  /** `os_frame_badge`: the badge of the app whose frame asked. */
  frameBadge(id: string, count?: number, text?: string): Promise<void>;
  /** An app is to be shown inside the window; returns the unsubscribe. */
  onOpen(cb: (id: string) => void): () => void;
  /** An action call waits for app `id` (`os://app-ensure`): run its page in the background, never shown, no focus taken. */
  onEnsure?(cb: (id: string) => void): () => void;
  /** BOS-25: the native calls for the app of a frame (`os_frame_*`); the host checks the manifest permission. */
  framePickFolder(id: string, title?: string): Promise<string | null>;
  framePickFile(id: string, title?: string): Promise<string | null>;
  /** WEB-6: the person's Files for the in-app picker drawn over it: a browser's over HTTP (list, upload, download URL); LOCALREPO-PHONE-1: on a device host listed through os_fs_info (no upload). */
  webFiles?: import("./webFiles").FilesApi;
  frameOpenExternal(id: string, url: string): Promise<void>;
  frameLoginOpen(id: string, url: string): Promise<void>;
  frameLoginClose(id: string): Promise<void>;
  /** BOS-NOTIFY-1: a desktop notice of the app of a frame (`os_frame_notify`; `notifications`, rate-limited per app). */
  frameNotify(id: string, args: { title: string; text?: string; tag?: string; route?: string }): Promise<void>;
  /** BOS-NOTIFY-1: the person clicked a desktop notice of app `id` (`os://frame-notify-click`); returns the unsubscribe. */
  onFrameNotifyClick(cb: (e: { id: string; tag: string | null; route: string | null }) => void): () => void;
  /** OS-NOTIFY-1: app `id` showed a notice (`os://os-notice`, to the shell only); the shell draws it inside BattalionOS. */
  onOsNotice?(cb: (e: OsNoticeIn) => void): () => void;
  /** OS-NOTIFY-1: the person clicked an in-OS notice (`os_notice_click`): the host opens the app and tells its frame `os_notify_click`. */
  noticeClick?(id: string, tag: string | null, route: string | null): Promise<void>;
  /** OS-NOTIFY-2: the OS's own notices waiting for the shell, once (`os_take_os_notices`); their `id` is empty. */
  takeOsNotices?(): Promise<OsNoticeIn[]>;
  /** FS-API-1: a file call of the app of a frame (`os_frame_fs`); the host checks `files.read` and the path. */
  frameFs(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** FS-API-2: app `id`'s frame closed: the host drops its file watches (`os_frame_fs_close`). */
  frameFsClose?(id: string): Promise<void>;
  /** APP-API-1: a store call of app `id`'s page (`os_frame_store`): its own key/value store. */
  frameStore?(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** OS-GAP-NET-1: an OS capability call of app `id`'s page (`os_frame_cap`: `keystore.*`, `net.*`, `schedule.*`). */
  frameCap?(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** OS-GAP-NET-1: app `id`'s schedule is due (`os://app-wake` `{id, name}`); returns the unsubscribe. */
  onAppWake?(cb: (e: { id: string; name: string }) => void): () => void;
  /** OS-GAP-NET-1: the network changed (`os://network`); returns the unsubscribe. */
  onNetwork?(cb: () => void): () => void;
  /** RUNNING-TRUTH-1: the connection to the server is back after it was lost. Absent on a host that is its own server. */
  onReconnect?(cb: () => void): () => void;
  /** BUG-HUNT-2: that connection was lost; it is tried again until [`onReconnect`]. */
  onLost?(cb: () => void): () => void;
  /** OS-GAP-NET-1: the origins the person allows apps (`net.*`): the prompt, its answer, and Settings' list and revoke. */
  net?: NetApi;
  /** OS-ASK-QUEUE-5: the OS queue of requests to the person (apps post with `ask.*`). */
  ask?: AskApi;
  /** WEB-7: Settings > System: the host, app cost and call latency (`os_telemetry_*`). */
  telemetry?: TelemetryApi;
  /** FS-PRIVATE-1: Settings > Folders apps can't see (`os_fs_private_*`). */
  privateFolders?: PrivateFoldersApi;
  /** UNIFY-WEB-1: Settings > Browser access: the desktop serves the browser version of itself (`os_browser_access_*`). Desktop only. */
  browserAccess?: BrowserAccessApi;
  /** OS-BIN-1: Settings > Path: the BattalionOS Path, its tools, the person's folders and the outside-terminals switch. */
  path?: PathApi;
  /** UR-8: Settings > Users (`os_users_*`, `os_guest_set`, `os_login_set`); gated by `os.users.manage` on the host. */
  users?: UsersApi;
  /** KEYS-UI-1: Settings > Signing keys (`os_signing_*`); the host refuses anyone without `os.keys.manage` and every caller that is not
   *  on this computer. */
  signingKeys?: SigningKeysApi;
  /** PAIR-4: Settings > Paired computers (`os_peer_*`, PAIR-1); the host refuses anyone without `os.peers.manage` (owner only). */
  peers?: PeersApi;
  /** FS-API-1: a watched path of app `id` changed (`os://frame-fs-changed`); returns the unsubscribe. */
  onFrameFsChanged(cb: (e: { id: string; watch: string; path: string; change: string }) => void): () => void;
  /** OPEN-WITH-1: app `id`'s page asks to open a file (`os_frame_open_with`): `{opened, path}`, or `{choose, path, ext}` for the chooser. */
  frameOpenWith?(id: string, args: Record<string, unknown>): Promise<OpenWithResult>;
  /** OPEN-WITH-1: the person chose `appId` for `path` (`os_open_with_pick`); `always` remembers it for the type. */
  openWithPick?(path: string, appId: string, always: boolean): Promise<OpenWithResult>;
  /** OPEN-WITH-1: the default app per extension (`os_open_with_defaults`); `clear` forgets one first. */
  openWithDefaults?(clear?: string): Promise<Record<string, string>>;
  /** PCREPO-3: share My apps with paired phones (os_pc_repo_*); desktop only. */
  pcRepo?: PcRepoApi;
  /** OPEN-WITH-1: the files handed to app `id` since it last asked (`os_frame_open_file_take`). */
  frameOpenFileTake?(id: string): Promise<string[]>;
  /** OPEN-WITH-1: a file was handed to app `id` (`os://open-file`); returns the unsubscribe. */
  onOpenFile?(cb: (e: { id: string; path: string }) => void): () => void;
  /** CAL-AGENT-1: the action calls handed to app `id` (`os_frame_action_take`) and its answer to one (`os_frame_action_done`). */
  frameActionTake?(id: string): Promise<unknown[]>;
  frameActionDone?(id: string, args: Record<string, unknown>): Promise<unknown>;
  /** CAL-AGENT-1: an action call waits for app `id` (`os://app-action`); returns the unsubscribe. */
  onAppAction?(cb: (e: { id: string }) => void): () => void;
  /** FS-API-1: the OS root folder (`os_fs_info`), shown in Settings. */
  fsInfo(): Promise<{ root: string }>;
  /** AND-4: a page's native call on a phone, checked by the host against the app's manifest: `{call, args}` for its slot. */
  framePhoneCall(id: string, cmd: string, args?: Record<string, unknown>): Promise<{ call: string; args: unknown }>;
  /** WM-2: a window call for the app of a frame (`os_frame_win_<x>` for `os_win_<x>`); the host checks the `window` permission. */
  frameWin(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** WM-8: the OS moved or resized float `wid` of app `id` (`os_shell_win_bounds`). */
  shellWinBounds?(id: string, wid: string, bounds: { x: number; y: number; w: number; h: number }): Promise<unknown>;
  /** WM-8: "Pop out to its own window": float `wid` becomes a native window, same key and route (`os_shell_win_pop_out`). */
  shellWinPopOut?(id: string, wid: string): Promise<unknown>;
  /** WINDOW-MODEL-1: open (from its `ui.window`) or bring forward app `id`'s main window; the window row. Absent: no window manager (a phone). */
  shellWinMain?(id: string): Promise<Win>;
  /** WINDOW-MODEL-1: the OS's own window call on a window of app `id` (taskbar, OS-drawn chrome); no `window` permission of the app. */
  shellWin?(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** WM-2: `os://win` (the payload as the host sent it, `{bos:1, event:"os_win", id, wid, change, ...}`); returns the unsubscribe. */
  onWin(cb: (payload: unknown) => void): () => void;
  /** The sign-in window of an app reached an address (`os://frame-login-url`) or ended (`os://frame-login-closed`); returns the unsubscribe. */
  onFrameLogin(cb: (e: { id: string; url?: string; closed?: boolean }) => void): () => void;
  /** BOS-19: the app a start from outside asked for (`--open <id>`), once; `null` when none (`os_take_open_request`). */
  takeOpenRequest(): Promise<string | null>;
  /** A start from outside asked for an app while this window runs (`os://open-request`); returns the unsubscribe. */
  onOpenRequest(cb: () => void): () => void;
  openLogin(): Promise<void>;
  /** Ends the OS process only; running apps keep running. */
  exit(): Promise<void>;
  /** Calls [cb] on any change the host pushes; returns the unsubscribe. */
  onChange(cb: () => void): () => void;
  /** Install, update, rollback and remove progress; returns the unsubscribe. */
  onProgress(cb: (p: ArmoryProgress) => void): () => void;
  /** BOS-30: what the OS knows about its own update (`os_update_state`; no network). */
  osUpdateState(): Promise<OsUpdateInfo>;
  /** Read the OS feed now (`os_update_check`). A missing feed is not an error: the answer is what was known. */
  osUpdateCheck(): Promise<OsUpdateInfo>;
  /** BOS-NIGHTLY-CHANNEL-1: put the OS on another update channel and check again (`os_update_set_channel`). */
  osUpdateSetChannel?(channel: string): Promise<OsUpdateInfo>;
  /** AUTO-UPDATE-1: "Install updates automatically" for this device (`os_auto_update_get`). */
  autoUpdateGet?(): Promise<AutoUpdateInfo>;
  /** AUTO-UPDATE-1: change any of the fields; the answer is the stored choice (`os_auto_update_set`). */
  autoUpdateSet?(patch: Partial<Pick<AutoUpdateInfo, "os" | "apps" | "idleOnly">> & { quietStart?: number; quietEnd?: number }): Promise<AutoUpdateInfo>;
  /** Download, verify, stop the apps, install, start again (`os_update_install`). Returns only when it did not work. */
  osUpdateInstall(): Promise<void>;
  /** A check of the OS feed finished (`os://os-update`); returns the unsubscribe. */
  onOsUpdate(cb: (i: OsUpdateInfo) => void): () => void;
  /** The apps the first run just installed, once (`os_take_first_run_notice`). */
  takeFirstRunNotice(): Promise<string[]>;
  /** The first-run install of the default apps progressed (`os://first-run`); returns the unsubscribe. */
  onFirstRun(cb: (e: FirstRunEvent) => void): () => void;
  /** BOS-ARMORY-APP-1: an Armory call of app `id`'s page (`os_frame_armory`); the host checks `armory.manage`. */
  frameArmory?(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** BOS-ARMORY-APP-1: the host events the Armory app hears (progress, an app changed, the OS update); returns the unsubscribe. */
  onArmoryEvent?(cb: (event: ArmoryEvent, payload: unknown) => void): () => void;
  /** BOS-ARMORY-APP-1: "Repair Armory": the apps the OS carries are put back from its own copy (`os_armory_repair`). */
  armoryRepair?(): Promise<unknown>;
  /** SVC-APP-2: the OS keystore (`os_keystore_*`, `os://keystore`, `os://keystore-request`). Optional: a host without one shows no lock
   *  indicator. */
  keystore?: KeystoreApi;
  /** SVC-APP-2: the OS session locked or unlocked (`os://session`); every app page hears it as `os_session`. Returns the unsubscribe. */
  onSession?(cb: (locked: boolean) => void): () => void;
  /** FAR-LOCK-1: another person signed in on this screen than the one before (`os://login-changed` `switched`). Returns the unsubscribe. */
  onPersonChanged?(cb: () => void): () => void;
  /** REVIEW-NEXT-2 D3: this window's person signed in or unlocked (`os://login-changed` `{locked: false}`). Returns the unsubscribe. */
  onSignedIn?(cb: () => void): () => void;
  /** SOURCES-LIVE-1: where apps come from changed (`os://sources-changed`, `{what, sources, updates}`): the OS noticed it by itself.
   *  The shell reads its lists again and tells every app page `os_sources_changed`. Returns the unsubscribe. */
  onSourcesChanged?(cb: (change: unknown) => void): () => void;
}

/** OS-GAP-NET-1: one origin an app was allowed. */
export interface NetGrant { origin: string; localNet: boolean; insecure: boolean; grantedAt: number }
/** OS-GAP-NET-1: an app asks to connect to `origin` (`os://net-origin-request`). */
export interface NetOriginRequest { rid: string; id: string; name: string; origin: string; localNet: boolean; insecure: boolean; reason?: string | null }
/** WEB-7: one timed name of a minute (a command, a capability, a route class): count, errors by code, bytes, a latency histogram. */
export interface TelemetryTiming { n: number; err: Record<string, number>; bytes: number; sum_ms: number; hist: number[] }
/** WEB-7: one minute of the system (the shape of a line of `telemetry/<day>.jsonl`). */
export interface TelemetryRollup {
  t: number;
  samples: number;
  host: { cpu: number | null; cpu_max: number | null; steal: number | null; load: number[] | null; mem_used: number | null; mem_avail: number | null; mem_limit: number | null; cpu_limit: number | null; disk_used: number | null; disk_free: number | null };
  procs: { user: string; app: string; cpu: number | null; rss: number; threads: number; fds: number; restarts: number }[];
  calls: Record<string, TelemetryTiming>;
  routes: Record<string, TelemetryTiming>;
  sessions: number;
  active: number;
  sockets: number;
}
/** WEB-7: `os_telemetry_get`. */
export interface TelemetryState { on: boolean; settings: { enabled: boolean | null; sampleMs: number; retainDays: number; maxMb: number; prometheus: boolean }; bucketMs: number[]; now: TelemetryRollup | null; canChange: boolean }
/** WEB-7: Settings > System (`os_telemetry_*`): read needs `os.telemetry.read`, set and clear need `os.settings`. */
export interface TelemetryApi {
  get(): Promise<TelemetryState>;
  range(from: number, to: number, group?: "minute" | "hour" | "day"): Promise<{ lines: TelemetryRollup[]; bucketMs: number[] }>;
  set(patch: { enabled?: boolean; retainDays?: number; maxMb?: number; prometheus?: boolean }): Promise<{ on: boolean }>;
  clear(): Promise<void>;
}
/** UNIFY-WEB-1: `os_browser_access_get`. */
export interface BrowserAccessState { enabled: boolean; port: number; lan: boolean; running: boolean; url: string | null; urls: string[]; loginOn: boolean; webShell: boolean; error: string | null; defaultPort: number }
/** UNIFY-WEB-1: Settings > Browser access (`os_browser_access_*`, right `os.settings`; a change only at the desktop). */
export interface BrowserAccessApi {
  get(): Promise<BrowserAccessState>;
  set(patch: { enabled?: boolean; port?: number; lan?: boolean }): Promise<BrowserAccessState>;
}
/** OS-ASK-QUEUE-5: one input of a request in the OS queue. `custom:<app>/<kind>` is drawn as its `fallback` kind. */
export interface AskField {
  name: string; label: string; kind: string; help: string; required: boolean;
  options: { label: string; description: string }[]; multi: boolean; multiline: boolean;
  /** `hidden`: what the asker allows (`once`, `save`, `either`). */
  keep: string; store: string; fallback: string;
}
/** OS-ASK-QUEUE-5: a request in the OS queue (`os://ask-request`). The asker's name is the OS's; there is no value in it. */
export interface AskRequest { id: string; poster: { kind: string; id: string; name: string }; title: string; body: string; fields: AskField[]; deliverTo: string | null; state: string }
/** OS-ASK-QUEUE-5: the person's answer (`os_ask_reply`): a hidden value in `values` goes to the OS, which hands it over or saves it. */
export interface AskAnswer { decline?: boolean; values: Record<string, string | string[]>; keep: Record<string, "once" | "save"> }
/** OS-ASK-QUEUE-5: the OS's own queue and window. */
export interface AskApi {
  list(): Promise<AskRequest[]>;
  onRequest(cb: (r: AskRequest) => void): () => void;
  onClosed(cb: (id: string) => void): () => void;
  reply(id: string, answer: AskAnswer): Promise<void>;
}
export interface NetApi {
  onRequest(cb: (r: NetOriginRequest) => void): () => void;
  /** A prompt timed out on the host side (`os://net-origin-answered` `{rid}`): close it. */
  onAnswered(cb: (rid: string) => void): () => void;
  answer(rid: string, allow: boolean): Promise<boolean>;
  grants(): Promise<{ id: string; name: string; origins: NetGrant[] }[]>;
  revoke(id: string, origin: string): Promise<boolean>;
}

/** The host's three seams (the shape `__TAURI__` has): a command call, an event listener, and this window. */
interface Tauri {
  core: { invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown> };
  event: { listen(name: string, cb: (e: { payload: unknown }) => void, options?: { target: string }): Promise<() => void> };
  window?: { getCurrentWindow(): TauriWindow };
}
/** The web host once `webOs` is installed (see `createWebOs`); the desktop's bridge wins whenever this page may use it. */
let webHost: Tauri | null = null;
/** PAIR-FIX-1: the desktop's bridge, only for the window's own page. WebView2 hands it to every frame in the window as well: a
 *  paired server's desktop shown there must use its own server, and the desktop's own page framed by someone else must do nothing. */
const bridge = (): Tauri | undefined => {
  const t = inFrame() ? undefined : (globalThis as { __TAURI__?: Tauri }).__TAURI__;
  return t && { ...t, event: ownEvents(t) };
};
/** LOCK-PERSON-1: this window listens by its own label. A listener that names no window hears what the host sends to any of them,
 *  and more than one person's windows can be open on one screen. */
export const ownEvents = (t: Tauri): Tauri["event"] => ({
  listen: (name, cb) => {
    const label = t.window?.getCurrentWindow?.()?.label;
    return label ? t.event.listen(name, cb, { target: label }) : t.event.listen(name, cb);
  },
});
const tauri = (): Tauri => {
  const t = bridge() ?? webHost;
  if (!t) throw new Error("BattalionOS host not available");
  return t;
};
const call = <T,>(cmd: string, args?: Record<string, unknown>) => tauri().core.invoke(cmd, args) as Promise<T>;

/** A host with no folder dialog of its own: a phone answers `[not_available]`, a server `[client_picks]` (UNIFY-4). */
const NO_HOST_PICKER = /\[(not_available|client_picks)\]/;
const noHostPicker = (e: unknown): boolean =>
  ["not_available", "client_picks"].includes(String((e as { code?: unknown } | null)?.code ?? "")) || NO_HOST_PICKER.test(e instanceof Error ? e.message : String(e));

/**
 * ARMORY-LOCAL-2 "Add folder...": list a folder holding catalog.json as a local repo. No `path`: the host's folder dialog; a host
 * without one (LOCALREPO-PHONE-1: a phone, a browser) gets the OS's in-app picker over the person's own Files, and the folder chosen
 * there is sent as a Files path (`inFiles`), checked by the host's Files rules. Cancelling either picker does nothing.
 */
export async function linkLocalRepo(
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>,
  picker: import("./webFiles").PickerHost,
  name: string,
  path?: string,
): Promise<void> {
  try {
    await invoke("os_local_repo_link", { name, path });
    return;
  } catch (e) {
    if (path !== undefined || !noHostPicker(e)) throw e;
  }
  const inFiles = await picker.request("folder", "Choose a local repo folder (with catalog.json)");
  if (inFiles === null) return;
  await invoke("os_local_repo_link", { name, path: inFiles, inFiles: true });
}

type TauriWindow = { label?: string; minimize(): Promise<void>; toggleMaximize(): Promise<void>; close(): Promise<void>; startDragging(): Promise<void>; startResizeDragging(d: string): Promise<void>; isMaximized(): Promise<boolean>; onResized(cb: () => void): Promise<() => void> };
const win = (): TauriWindow => {
  const w = tauri().window;
  if (!w) throw new Error("This host has no window");
  return w.getCurrentWindow();
};

/** WEB-4: what the host says it can do; a screen hides what is not in `features` (no device if-statements in screens). */
export interface PlatformInfo { platform: string; features: string[] }
/** WEB-4: the window of this page as the chrome sees it. A browser tab has no native window: the calls do nothing. */
export type HostWindow = TauriWindow;

/** BOS-31: a developer build says so (the window mark), and reports its dev apps' reloads and load failures. Absent in a release build. */
export interface DevAppEvent { id: string; status: "started" | "restarted" | "failed"; ms?: number; error?: string }
/** UNIFY-2: the host's answer for every client (`os_platform`, the shell table): the platform it runs on (`windows`, `android`,
 * ..., or `server`), the features it has, the dev mark (BOS-31) and the taskbar setting `groupWindows` (WM-3). The same call on
 * the desktop, the phone and a server: no client keeps a feature list of its own. */
export interface HostPlatform { platform?: string; features?: string[]; dev?: boolean; groupWindows?: boolean }
const readPlatform = (invoke: (cmd: string) => Promise<unknown>): Promise<HostPlatform> => {
  try {
    return invoke("os_platform").then((r) => (r ?? {}) as HostPlatform, () => ({}));
  } catch {
    return Promise.resolve({});
  }
};
/** The one reader of `os_platform`. Never throws: no host (a test) or a refused call reads as `{}`. */
export const platformInfo = (): Promise<HostPlatform> => readPlatform((cmd) => call(cmd));
/** WEB-4: the `Os.platform()` answer from the host's; a host that does not answer has no feature. */
const toPlatformInfo = (p: HostPlatform): PlatformInfo => ({ platform: p.platform ?? "unknown", features: p.features ?? [] });
export const devMark = (): Promise<boolean> => platformInfo().then((r) => r.dev === true);
/** WM-3: the setting `bos.taskbar.groupWindows` (os.json `{"taskbar": {"groupWindows": false}}`); true unless the host says false. */
export const taskbarGroupWindows = (): Promise<boolean> => platformInfo().then((r) => r.groupWindows !== false);
/** AND-UI-1: the platform the host runs on (`android`, `windows`, ..., `server`), or null when the host does not say (or is absent). */
export const hostPlatform = (): Promise<string | null> => platformInfo().then((r) => r.platform ?? null);
export const onDevApp = (cb: (e: DevAppEvent) => void): (() => void) => {
  const sub = tauri().event.listen("os://dev-app", (e) => cb(e.payload as DevAppEvent));
  return () => void sub.then((off) => off());
};

/** OS-NOTIFY-1: an app's notice as the host tells the shell (`os://os-notice`); `app` is the app's name. */
export type OsNoticeIn = { id: string; app: string; title: string; text: string; tag: string | null; route: string | null };

export const hostOs: Os = {
  invoke: (cmd, args) => call(cmd, args),
  listen: (name, cb) => tauri().event.listen(name, (e) => cb(e.payload)),
  currentWindow: () => win(),
  platform: () => platformInfo().then(toPlatformInfo),
  window: {
    minimize: () => win().minimize(),
    toggleMaximize: () => win().toggleMaximize(),
    close: () => win().close(),
    startDrag: () => win().startDragging(),
    startResize: (edge) => win().startResizeDragging(edge),
    onMaximized(cb) {
      const w = win();
      const look = () => void w.isMaximized().then(cb, () => {});
      look();
      const sub = w.onResized(look);
      return () => void sub.then((off) => off());
    },
    workAreaInset: () => call<Inset>("os_main_inset"),
  },
  listApps: () => call("os_list_apps"),
  catalog: async () => normalizeCatalog(await call<Catalog>("os_catalog")),
  localRepos: async () => (await call<{ repos: LocalRepo[] }>("os_local_repos")).repos,
  addLocalRepo: async (name) => void (await call("os_local_repo_add", { name })),
  renameLocalRepo: async (name, newName) => void (await call("os_local_repo_rename", { name, newName })),
  removeLocalRepo: async (name) => void (await call("os_local_repo_remove", { name })),
  linkLocalRepo: (name, path) => linkLocalRepo(call, pickerHost, name, path),
  installFromFolder: (req) => call<FolderResult>("os_install_from_folder", { ...req }),
  pcSources: () => call<PcSourcesInfo>("os_pc_sources"),
  pcPairCheck: (payload) => call<{ name: string; endpoints: string[] }>("os_pc_pair_check", { payload }),
  pcPair: async (payload, deviceName) => void (await call("os_pc_pair", { payload, deviceName })),
  pcUnpair: async (id) => void (await call("os_pc_unpair", { id })),
  pcAutoUpdate: async () => void (await call("os_pc_auto_update")),
  developerInstalls: async (on) => (await call<{ on: boolean }>("os_developer_installs", on === undefined ? {} : { on })).on,
  personalRequests: () => call<PersonalOffer[]>("os_personal_requests"),
  personalAnswer: (rid, approve) => call<PersonalAnswer>("os_personal_answer", { rid, approve }),
  onPersonalRequest(cb) {
    const sub = tauri().event.listen("os://personal-request", () => cb());
    return () => void sub.then((off) => off());
  },
  collectionRequests: () => call<CollectionRequest[]>("os_pc_collection_requests"),
  collectionAnswer: (deviceId, slug, allow) => call<{ state: string }>("os_pc_collection_answer", { deviceId, slug, allow }),
  onCollectionRequest(cb) {
    const sub = tauri().event.listen("os://collection-request", () => cb());
    return () => void sub.then((off) => off());
  },
  onCollectionAnswered(cb) {
    const sub = tauri().event.listen("os://collection-answered", (e) => cb(e.payload as CollectionAnswered));
    return () => void sub.then((off) => off());
  },
  actionRequests: () => call<ActionOffer[]>("os_action_requests"),
  actionAnswer: (rid, approve, planGaveUp, always) => call<ActionAnswer>("os_action_answer", { rid, approve, planGaveUp, always }),
  actionRules: () => call<ActionRule[]>("os_action_rules"),
  actionRuleRemove: (agent, id, action) => call<{ removed: boolean }>("os_action_rule_remove", { agent, id, action }),
  onActionRequest(cb) {
    const sub = tauri().event.listen("os://action-request", () => cb());
    return () => void sub.then((off) => off());
  },
  install: async (id, channel, accept) => sourceAsk(await call("os_install_app", { id, channel, accept })),
  update: async (id, now, accept) => {
    const r = await call<Record<string, unknown>>("os_update_app", { id, now: now ?? false, accept });
    return r && r.notReady ? (r as unknown as NotReady) : sourceAsk(r);
  },
  updateLater: async (id) => void (await call("os_update_later", { id })),
  setChannel: async (id, channel) => void (await call("os_set_app_channel", { id, channel })),
  switchSource: async (id, source, fingerprint) => void (await call("os_switch_app_source", { id, source, fingerprint })),
  onAppUpdated(cb) {
    const sub = tauri().event.listen("os://app-updated", (e) => cb((e.payload as { id: string }).id));
    return () => void sub.then((off) => off());
  },
  remove: async (id) => void (await call("os_remove_app", { id })),
  rollback: async (id) => void (await call("os_rollback_app", { id })),
  startApp: async (id) => void (await call("os_start_app", { id })),
  stopApp: async (id) => void (await call("os_stop_app", { id })),
  openAppWindow: (id) => call("os_open_app_window", { id }),
  appPage: (id) => call("os_app_page", { id }),
  appStatus: (id) => call("os_app_status", { id }),
  appHealth: (id) => call("os_app_health", { id }),
  frameBadge: async (id, count, text) => void (await call("os_frame_badge", { id, count, text })),
  onOpen(cb) {
    const sub = tauri().event.listen("os://app-open", (e) => cb(String(e.payload)));
    return () => void sub.then((off) => off());
  },
  onEnsure(cb) {
    const sub = tauri().event.listen("os://app-ensure", (e) => cb(String(e.payload)));
    return () => void sub.then((off) => off());
  },
  framePickFolder: (id, title) => call("os_frame_pick_folder", { id, title }),
  framePickFile: (id, title) => call("os_frame_pick_file", { id, title }),
  frameOpenExternal: async (id, url) => void (await call("os_frame_open_external", { id, url })),
  frameLoginOpen: async (id, url) => void (await call("os_frame_login_open", { id, url })),
  frameLoginClose: async (id) => void (await call("os_frame_login_close", { id })),
  frameNotify: async (id, args) => void (await call("os_frame_notify", { id, args })),
  onFrameNotifyClick(cb) {
    const sub = tauri().event.listen("os://frame-notify-click", (e) => cb(e.payload as { id: string; tag: string | null; route: string | null }));
    return () => void sub.then((off) => off());
  },
  onOsNotice(cb) {
    const sub = tauri().event.listen("os://os-notice", (e) => cb(e.payload as OsNoticeIn));
    return () => void sub.then((off) => off());
  },
  noticeClick: async (id, tag, route) => void (await call("os_notice_click", { id, tag, route })),
  takeOsNotices: () => call("os_take_os_notices"),
  frameFs: (id, cmd, args) => call("os_frame_fs", { id, cmd, args }),
  frameFsClose: async (id) => void (await call("os_frame_fs_close", { id })),
  frameStore: (id, cmd, args) => call("os_frame_store", { id, cmd, args }),
  frameCap: (id, cmd, args) => call("os_frame_cap", { id, cmd, args }),
  onAppWake(cb) {
    const sub = tauri().event.listen("os://app-wake", (e) => cb(e.payload as { id: string; name: string }));
    return () => void sub.then((off) => off());
  },
  onNetwork(cb) {
    const sub = tauri().event.listen("os://network", () => cb());
    return () => void sub.then((off) => off());
  },
  ask: {
    list: () => call<AskRequest[]>("os_ask_list"),
    onRequest(cb) {
      const sub = tauri().event.listen("os://ask-request", (e) => cb(e.payload as AskRequest));
      return () => void sub.then((off) => off());
    },
    onClosed(cb) {
      const sub = tauri().event.listen("os://ask-closed", (e) => cb(String((e.payload as { id?: unknown } | null)?.id ?? "")));
      return () => void sub.then((off) => off());
    },
    reply: async (id, answer) => {
      await call("os_ask_reply", { id, answer });
    },
  },
  net: {
    onRequest(cb) {
      const sub = tauri().event.listen("os://net-origin-request", (e) => cb(e.payload as NetOriginRequest));
      return () => void sub.then((off) => off());
    },
    onAnswered(cb) {
      const sub = tauri().event.listen("os://net-origin-answered", (e) => cb(String((e.payload as { rid?: unknown } | null)?.rid ?? "")));
      return () => void sub.then((off) => off());
    },
    answer: (rid, allow) => call<boolean>("os_net_origin_answer", { rid, allow }),
    grants: () => call<{ id: string; name: string; origins: NetGrant[] }[]>("os_net_grants"),
    revoke: (id, origin) => call<boolean>("os_net_grant_revoke", { id, origin }),
  },
  privateFolders: privateFoldersApi(call, noHostPicker, (title) => pickerHost.request("folder", title)),
  browserAccess: {
    get: () => call<BrowserAccessState>("os_browser_access_get"),
    set: (patch) => call<BrowserAccessState>("os_browser_access_set", patch),
  },
  telemetry: {
    get: () => call<TelemetryState>("os_telemetry_get"),
    range: (from, to, group) => call("os_telemetry_range", { from, to, group }),
    set: (patch) => call("os_telemetry_set", patch),
    clear: () => call<void>("os_telemetry_clear"),
  },
  peers: {
    list: () => call<PeerList>("os_peer_list"),
    start: (url) => call<PairOffer>("os_peer_pair_start", url ? { url } : {}),
    cancel: async () => void (await call("os_peer_pair_cancel")),
    add: (target, allowWrite) => call<PeerRow>("os_peer_add", { ...target, allowWrite }),
    set: (id, patch) => call<PeerRow>("os_peer_set", { id, ...patch }),
    remove: (id) => call<{ removed: boolean; secretRemoved: boolean }>("os_peer_remove", { id }),
    open: (id) => call<PeerOpen>("os_peer_open", { id }),
    setup: (id, step, fields) => call("os_peer_setup", { ...fields, id, step }),
    update: (id, step, fields) => call("os_peer_update", { ...fields, id, step }),
    server: (step, fields) => call("os_server_setup", { ...fields, step }),
  },
  signingKeys: {
    list: async () => (await call<{ keys: SigningKey[] }>("os_signing_keys")).keys,
    make: (kind, name) => call<SigningKey>("os_signing_key_make", { kind, name }),
    add: (kind, name, password) => call<SigningKey | null>("os_signing_key_add", { kind, name, password }),
    backup: (id, passphrase, backupPassphrase) => call<SigningKey | null>("os_signing_key_backup", { id, passphrase, backupPassphrase }),
    remove: async (id, passphrase) => void (await call("os_signing_key_remove", { id, passphrase })),
    requests: async () => (await call<{ requests: SignRequest[] }>("os_signing_requests")).requests,
    allow: async (r) => void (await call("os_signing_answer", { ...r, allow: true })),
    refuse: async (rid) => void (await call("os_signing_answer", { rid, allow: false })),
    onRequest(cb) {
      const sub = tauri().event.listen("os://signing-request", () => cb());
      return () => void sub.then((off) => off());
    },
  },
  users: {
    list: () => call<UserRow[]>("os_users_list"),
    add: (id, name, role) => call<UserRow>("os_users_add", { id, name, role }),
    remove: (id, wipe) => call<void>("os_users_remove", { id, wipe: !!wipe }),
    setRole: (id, role) => call<void>("os_users_set_role", { id, role }),
    setPassword: (id, password) => call<void>("os_users_password_set", { id, password }),
    setGuest: (enabled) => call<{ guestEnabled: boolean }>("os_guest_set", { enabled }).then((r) => r.guestEnabled),
    loginStatus: () => call<LoginStatus>("os_login_status"),
    setLogin: (enabled) => call<{ enabled: boolean }>("os_login_set", { enabled }),
    backups: () => call<BackupRow[]>("os_users_backups_list"),
    deleteBackup: (name) => call<void>("os_users_backup_delete", { name }),
  },
  path: {
    get: () => call<PathView>("os_path_get"),
    setFolders: (folders) => call<PathView>("os_path_set_folders", { folders }),
    outsideTerminals: (on) => call<PathView>("os_path_outside_terminals", { on }),
    open: (command) => call<{ terminal: number; title: string }>("os_terminal_open", { command, title: command }).then(() => undefined),
  },
  onFrameFsChanged(cb) {
    const sub = tauri().event.listen("os://frame-fs-changed", (e) => cb(e.payload as { id: string; watch: string; path: string; change: string }));
    return () => void sub.then((off) => off());
  },
  fsInfo: () => call("os_fs_info"),
  // LOCALREPO-PHONE-1: the person's own Files for the in-app picker (FilePicker) on a host with no folder dialog of its own (a
  // phone): listed by the shell through os_fs_info. No upload here (the files are already on this device). The browser's own
  // replaces it (createWebOs: over HTTP, with upload).
  webFiles: {
    list: async (folder, cursor) => {
      const r = await call<{ entries?: import("./webFiles").FileEntry[]; cursor?: string | null }>("os_fs_info", { path: folder, ...(cursor ? { cursor } : {}) });
      return { entries: r.entries ?? [], cursor: r.cursor ?? null };
    },
  },
  frameOpenWith: (id, args) => call("os_frame_open_with", { id, args }),
  openWithPick: (path, appId, always) => call("os_open_with_pick", { path, appId, always }),
  openWithDefaults: (clear) => call("os_open_with_defaults", clear ? { clear } : {}),
  pcRepo: {
    status: () => call<PcRepoStatus>("os_pc_repo_status"),
    set: (enabled, lan) => call<PcRepoStatus>("os_pc_repo_set", { enabled, lan }),
    pair: () => call<PcRepoPairOffer>("os_pc_repo_pair"),
    pairCancel: async () => void (await call("os_pc_repo_pair_cancel")),
    devices: async () => (await call<{ devices: PcRepoDevice[] }>("os_pc_repo_devices")).devices,
    revoke: async (deviceId) => (await call<{ removed: boolean }>("os_pc_repo_revoke", { deviceId })).removed,
    reset: () => call<PcRepoStatus>("os_pc_repo_reset"),
    notices: (enabled) => call<PcRepoStatus>("os_pc_repo_notices", { enabled }),
    testNotice: async () => (await call<{ phones: number }>("os_pc_repo_test_notice")).phones,
    deviceApprove: async (deviceId, enabled, kind) => (await call<{ devices: PcRepoDevice[] }>("os_pc_repo_device_approve", kind ? { deviceId, enabled, kind } : { deviceId, enabled })).devices,
    approvals: () => call<{ pending: unknown[]; audit: ApprovalAudit[] }>("os_pc_repo_approvals"),
    // destructured: scripts/scan reads a dotted "lan" as a host name
    localRepos: (on, { enabled, lan }) => call<PcRepoStatus>("os_pc_repo_set", { enabled, lan, localRepos: on }),
  },
  pcApprovals: () => call<PcApprovals>("os_pc_approvals"),
  pcApprovalAnswer: (pc, rid, approve) => call<{ state: string; approve: boolean; name: string; pcName: string }>("os_pc_approval_answer", { pc, rid, approve }),
  keystore: {
    status: () => call<VaultStatus>("os_keystore_status"),
    create: (passphrase) => call<VaultStatus>("os_keystore_create", { passphrase }),
    unlock: (passphrase, stayOpen) => call<VaultStatus>("os_keystore_unlock", { passphrase, stayOpen: !!stayOpen }),
    lock: async () => void (await call("os_keystore_lock")),
    settings: (s) => call<VaultStatus>("os_keystore_settings", s),
    onChange(cb) {
      const sub = tauri().event.listen("os://keystore", (e) => cb(e.payload as VaultStatus));
      return () => void sub.then((off) => off());
    },
    onRequest(cb) {
      const sub = tauri().event.listen("os://keystore-request", (e) => cb(e.payload as KeystoreRequest));
      return () => void sub.then((off) => off());
    },
  },
  onSession(cb) {
    const sub = tauri().event.listen("os://session", (e) => cb(!!(e.payload as { locked?: boolean } | null)?.locked));
    return () => void sub.then((off) => off());
  },
  onPersonChanged(cb) {
    const sub = tauri().event.listen("os://login-changed", (e) => { if (personChanged(e.payload)) cb(); });
    return () => void sub.then((off) => off());
  },
  onSignedIn(cb) {
    const sub = tauri().event.listen("os://login-changed", (e) => { if (signedIn(e.payload)) cb(); });
    return () => void sub.then((off) => off());
  },
  onSourcesChanged(cb) {
    const sub = tauri().event.listen("os://sources-changed", (e) => cb(e.payload));
    return () => void sub.then((off) => off());
  },
  onPersonalAnswered(cb) {
    const sub = tauri().event.listen("os://personal-answered", (e) => cb(e.payload as RemoteAnswered));
    return () => void sub.then((off) => off());
  },
  onInboxTrouble(cb) {
    const sub = tauri().event.listen("os://inbox-trouble", (e) => cb(e.payload as { trouble: boolean; message: string }));
    return () => void sub.then((off) => off());
  },
  frameOpenFileTake: (id) => call("os_frame_open_file_take", { id }),
  frameActionTake: (id) => call("os_frame_action_take", { id }),
  frameActionDone: (id, args) => call("os_frame_action_done", { id, args }),
  onAppAction(cb) {
    const sub = tauri().event.listen("os://app-action", (e) => cb(e.payload as { id: string }));
    return () => void sub.then((off) => off());
  },
  onOpenFile(cb) {
    const sub = tauri().event.listen("os://open-file", (e) => cb(e.payload as { id: string; path: string }));
    return () => void sub.then((off) => off());
  },
  framePhoneCall: (id, cmd, args) => call("os_frame_phone_call", { id, cmd, args: args ?? {} }),
  frameWin: (id, cmd, args) => call(cmd.replace(/^os_win_/, "os_frame_win_"), { id, args }),
  shellWinBounds: (id, wid, bounds) => call("os_shell_win_bounds", { id, wid, bounds }),
  shellWinPopOut: (id, wid) => call("os_shell_win_pop_out", { id, wid }),
  shellWinMain: (id) => call("os_shell_win_main", { id }),
  shellWin: (id, cmd, args) => call("os_shell_win", { id, cmd, args }),
  onWin(cb) {
    const sub = tauri().event.listen("os://win", (e) => cb(e.payload));
    return () => void sub.then((off) => off());
  },
  onFrameLogin(cb) {
    const a = tauri().event.listen("os://frame-login-url", (e) => cb(e.payload as { id: string; url: string }));
    const b = tauri().event.listen("os://frame-login-closed", (e) => cb({ ...(e.payload as { id: string }), closed: true }));
    return () => [a, b].forEach((s) => void s.then((off) => off()));
  },
  takeOpenRequest: () => call("os_take_open_request"),
  onOpenRequest(cb) {
    const sub = tauri().event.listen("os://open-request", () => cb());
    return () => void sub.then((off) => off());
  },
  openLogin: () => call("os_open_login"),
  exit: () => call("os_exit"),
  onChange(cb) {
    const subs = ["os://app-state", "os://app-window-closed", "os://login-changed", "os://badge"].map((n) => tauri().event.listen(n, () => cb()));
    return () => subs.forEach((s) => void s.then((off) => off()));
  },
  onProgress(cb) {
    const sub = tauri().event.listen("os://armory-progress", (e) => cb(e.payload as ArmoryProgress));
    return () => void sub.then((off) => off());
  },
  osUpdateState: () => call("os_update_state"),
  osUpdateCheck: () => call("os_update_check"),
  osUpdateSetChannel: (channel) => call("os_update_set_channel", { channel }),
  autoUpdateGet: () => call("os_auto_update_get"),
  autoUpdateSet: (p) => call("os_auto_update_set", { os: p.os, apps: p.apps, idleOnly: p.idleOnly, quietStart: p.quietStart, quietEnd: p.quietEnd }),
  osUpdateInstall: async () => {
    // Desktop: the host hands over to the installer and ends. Android (BOS-AND-SELFUPDATE-1): it answers the checked APK, which
    // goes to Android's installer here; when that does not install it, the apps start again and the reason is the error.
    await handAndroidApk(await call("os_update_install"), () => call("os_update_abort"));
  },
  onOsUpdate(cb) {
    const sub = tauri().event.listen("os://os-update", (e) => cb(e.payload as OsUpdateInfo));
    return () => void sub.then((off) => off());
  },
  takeFirstRunNotice: () => call("os_take_first_run_notice"),
  frameArmory: async (id, cmd, args) => {
    const r = await call<unknown>("os_frame_armory", { id, cmd, args });
    // AND-UPD-1: on Android the Armory app's OS install answers the checked APK (selfupdate.rs); it goes to Android's installer
    // here, as for the shell's own update. Elsewhere the answer is passed on as it was.
    return cmd === "os_armory_os_install" ? handAndroidApk(r, () => call("os_update_abort")) : r;
  },
  onArmoryEvent(cb) {
    const map: [string, ArmoryEvent][] = [["os://armory-progress", "os_armory_progress"], ["os://app-state", "os_armory_changed"], ["os://os-update", "os_armory_os_update"]];
    const subs = map.map(([name, ev]) => tauri().event.listen(name, (e) => cb(ev, e.payload)));
    return () => subs.forEach((s) => void s.then((off) => off()));
  },
  armoryRepair: () => call("os_armory_repair"),
  onFirstRun(cb) {
    const sub = tauri().event.listen("os://first-run", (e) => cb(e.payload as FirstRunEvent));
    return () => void sub.then((off) => off());
  },
};

/** The host sends `fromCache` as the list of sources served from the cache (an empty list is "none"); the shell wants a flag. */
export function normalizeCatalog(c: Catalog): Catalog {
  const f = c.fromCache as unknown;
  return { ...c, fromCache: Array.isArray(f) ? f.length > 0 : Boolean(f) };
}

/** BUG-HUNT-2: the host names the call and the right a role lacks (for a log); a person reads this instead. */
const NO_RIGHT = /needs the right [\w. ]+, which your role does not hold/;
export const errText = (e: unknown): string => {
  const t = typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
  return NO_RIGHT.test(t) ? "Your account may not see or change this. Ask the owner of this computer." : t;
};

/** COLL-SYNC-7: the `os_sync_*` calls of Settings > Sync, absent in a browser or an older host. */
export const syncApi: import("./sync").SyncApi = {
  status: () => call("os_sync_status"),
  setShare: (on) => call("os_sync_set_share", { on }),
  set: (side, device, slug, on, appId) => call("os_sync_set", { side, device, slug, on, appId }),
  consent: (pc, slug, appId, allow) => call("os_sync_consent", { pc, slug, appId, allow }),
  sheet: (appId, appName) => call("os_sync_sheet", { appId, appName }),
  now: (slug) => call("os_sync_now", { slug }),
  conflicts: (peer, slug) => call("os_sync_conflicts", { peer, slug }),
  resolve: (peer, slug, id, pick, fields) => call("os_sync_resolve", { peer, slug, id, pick, fields }),
  deleted: (slug) => call("os_sync_deleted", { slug }),
  restore: (slug, id) => call("os_sync_restore", { slug, id }),
};

// ---- WEB-4: the browser host ----------------------------------------------------------------------------------------------

/** True inside the desktop shell (Tauri); false in a browser tab. */
export const isDesktopHost = (): boolean => !!bridge();

export interface WebEnv {
  location?: Pick<Location, "protocol" | "host" | "assign"> & { search?: string };
  auth?: import("./webTransport").WebAuth;
  socket?: (url: string) => import("./webTransport").SocketLike;
  retryMs?: (attempt: number) => number;
  setTimer?: (fn: () => void, ms: number) => unknown;
  /** WEB-6: the page's picker host (default: the page's own); the in-app sheet answers the pickers of an app's page. */
  picker?: import("./webFiles").PickerHost;
  fetch?: typeof fetch;
  /** UNIFY-1: the shell's own view (logical px), the area its floats live in; default the page's inner size. */
  viewport?: () => { w: number; h: number };
}

/** The page of sign-in, next to the shell. */
export const LOGIN_PAGE = "login.html";

/** A browser tab has no native window: the chrome's buttons do nothing and the shell is always "restored". */
const tabWindow: HostWindow = {
  minimize: async () => {},
  toggleMaximize: async () => {},
  close: async () => {},
  startDragging: async () => {},
  startResizeDragging: async () => {},
  isMaximized: async () => false,
  onResized: async () => () => {},
};

/**
 * The `Os` over the WebSocket: the same commands and events as `hostOs`, sent as frames to `/v1/ws`. A lost socket reconnects
 * and resumes from the last event seq heard.
 */
export function createWebOs(env: WebEnv = {}): Os {
  const loc = env.location ?? globalThis.location;
  const auth = env.auth ?? createWebAuth();
  const t = createWebTransport({
    url: (since) => `${loc.protocol === "https:" ? "wss" : "ws"}://${loc.host}/v1/ws${since === null ? "" : `?since=${since}`}`,
    socket: env.socket,
    retryMs: env.retryMs,
    setTimer: env.setTimer,
    beforeReconnect: async () => {
      try {
        const s = await auth.session();
        return !s.login || s.signedIn;
      } catch {
        return true; // the server is not answering yet: keep trying
      }
    },
    onStopped: () => loc.assign(LOGIN_PAGE),
  });
  webHost = {
    core: { invoke: (cmd, args) => t.invoke(cmd, args) },
    event: { listen: (name, cb) => Promise.resolve(t.listen(name, (payload) => cb({ payload }))) },
    window: { getCurrentWindow: () => tabWindow },
  };
  const zero: Inset = { top: 0, right: 0, bottom: 0, left: 0 };
  const view = env.viewport ?? (() => ({ w: globalThis.innerWidth || 1200, h: globalThis.innerHeight || 800 }));
  // WEB-6: no native file dialog in a browser: the pickers open the in-app sheet over the person's Files.
  const picker = env.picker ?? pickerHost;
  const webFiles = createFilesApi({ fetch: env.fetch, csrf: async () => auth.csrf() ?? (await auth.session().catch(() => null))?.csrf ?? auth.csrf() });
  return {
    ...hostOs,
    // UNIFY-WEB-1: browser access is changed at the desktop it serves, never from a browser.
    browserAccess: undefined,
    webFiles,
    framePickFile: (_id, title) => picker.request("file", title),
    framePickFolder: (_id, title) => picker.request("folder", title),
    // UNIFY-4: the server checks the link and the app's `network` permission, then answers `{client_opens: url}`: the browser opens it.
    frameOpenExternal: async (id, url) => {
      const r = (await t.invoke("os_frame_open_external", { id, url })) as { client_opens?: unknown } | null;
      if (r && typeof r.client_opens === "string") globalThis.open?.(r.client_opens, "_blank", "noopener,noreferrer");
    },
    window: {
      minimize: tabWindow.minimize,
      toggleMaximize: tabWindow.toggleMaximize,
      close: tabWindow.close,
      startDrag: tabWindow.startDragging,
      startResize: tabWindow.startResizeDragging,
      onMaximized: (cb) => (cb(false), () => {}),
      workAreaInset: async () => zero,
      controls: false,
    },
    currentWindow: () => tabWindow,
    // UNIFY-2: the server answers its own platform and features (os_platform), as every host does.
    platform: () => readPlatform((cmd) => t.invoke(cmd)).then(toPlatformInfo),
    // UNIFY-1: the window manager is the server's too (the same state and rules, battalion_host::shell): a `windowed` app's
    // window is a draggable float in the page (FloatWindows), moved and resized through the same calls as on the desktop. Each
    // call carries the page's view, so a snap's halves and a restore's clamp are this browser's. A browser has no OS windows of
    // its own: no pop-out.
    frameWin: (id, cmd, args) => t.invoke(cmd.replace(/^os_win_/, "os_frame_win_"), { id, args, surface: view() }),
    shellWinBounds: (id, wid, bounds) => t.invoke("os_shell_win_bounds", { id, wid, bounds, surface: view() }),
    onReconnect: (cb) => t.onReconnect(cb),
    onLost: (cb) => t.onLost(cb),
    shellWinPopOut: undefined,
    shellWinMain: (id) => t.invoke("os_shell_win_main", { id, surface: view() }) as Promise<Win>,
    shellWin: (id, cmd, args) => t.invoke("os_shell_win", { id, cmd, args, surface: view() }),
    openLogin: async () => loc.assign(LOGIN_PAGE),
    // WEB-FIX-10: a refused sign-out is not swallowed: exit rejects (the shell shows "Could not exit") and the page stays,
    // since the person is still signed in.
    exit: async () => {
      await auth.logout();
      t.close();
      loc.assign(LOGIN_PAGE);
    },
  };
}

/**
 * The `Os` of this page: Tauri's when `__TAURI__` exists, else the WebSocket one. In a browser it first asks who is signed in:
 * a server that wants a sign-in and has none sends the page to `login.html` and answers `null` (nothing to draw).
 */
export async function pickOs(env: WebEnv = {}): Promise<Os | null> {
  if (isDesktopHost()) return hostOs;
  const loc = env.location ?? globalThis.location;
  const s = await within((env.auth ?? createWebAuth()).session(), OPEN_WAIT_MS, "This BattalionOS");
  // PAIR-FIX-1: a server that refuses pages of this address would refuse the live connection for ever: say so instead.
  if (s.openAt) throw new CallError("address", `This BattalionOS does not accept its desktop at this address. Open it at ${s.openAt} [address]`);
  if ((s.login || s.setup) && !s.signedIn) {
    // SETUP-2: a fresh server goes straight to "Create your account" (login.html); no token or link is carried.
    loc.assign(LOGIN_PAGE);
    return null;
  }
  return createWebOs(env);
}
