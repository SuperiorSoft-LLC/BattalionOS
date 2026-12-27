// SPDX-License-Identifier: MPL-2.0
//! Event names the host emits to windows. Frozen in docs/commands.md.

pub const APP_STATE: &str = "os://app-state";
/// The app id: an app is to be shown inside the OS window (`os_open_app_window`).
pub const APP_OPEN: &str = "os://app-open";
pub const APP_WINDOW_CLOSED: &str = "os://app-window-closed";
/// `{id, badge}` (`badge` a text or null) when an app sets or clears its badge.
pub const BADGE: &str = "os://badge";
pub const LOGIN_CHANGED: &str = "os://login-changed";
/// `{id, op, stage, bytes, total, percent}` while the Armory installs, updates, rolls back or removes an app.
pub const ARMORY_PROGRESS: &str = "os://armory-progress";
/// SOURCES-LIVE-1: where apps come from changed (`{what, sources, updates}`, battalion-host's `SourcesChange`), however it
/// changed: os.json edited, a local repo or linked folder written, a remote catalog or an installed app's feed updated. The OS
/// notices it by itself (`sources.rs`); the shell re-reads its list and tells every app frame `os_sources_changed`; every app's
/// process part hears the `sources` event. (It replaces SVC-APP-2's `os://catalog-changed`, which only a local repo command sent.)
pub const SOURCES_CHANGED: &str = "os://sources-changed";
/// `{status, ids?, id?, error?}` while the first-run install of the apps the installer asked for runs. `status` is `start`
/// (`ids`), `installed` (`id`), `done` (`ids`), `offline` or `failed` (`id`, `error`; Retry is `os_first_run_retry`), `already-done` or `nothing`.
pub const FIRST_RUN: &str = "os://first-run";
/// `{id, url}` (BOS-25): the sign-in window of app `id` reached a web address. The shell tells that app's frame.
pub const FRAME_LOGIN_URL: &str = "os://frame-login-url";
/// `{id}` (BOS-25): the sign-in window of app `id` is gone.
pub const FRAME_LOGIN_CLOSED: &str = "os://frame-login-closed";
/// `{id, tag, route}` (BOS-NOTIFY-1): the person clicked a desktop notice of app `id`. The shell brings the app forward and tells
/// that app's frame `{bos: 1, event: "os_notify_click", tag, route}`.
pub const FRAME_NOTIFY_CLICK: &str = "os://frame-notify-click";
/// `{id, app, title, text, tag, route}` (OS-NOTIFY-1): app `id` showed a notice (`os_notify`). Sent to the main window only; the
/// shell draws it inside BattalionOS (a toast on the desktop and a row in the tray's notice list), never as a host OS toast.
pub const OS_NOTICE: &str = "os://os-notice";
/// FS-API-1: a watched path under the OS root changed: `{id, watch, path, change}` (the shell tells that app's frame only).
pub const FRAME_FS_CHANGED: &str = "os://frame-fs-changed";
/// (OPEN-WITH-1) `{id, path}`: "open with" handed file `path` to app `id`; the shell tells that app's frame (`os_open_file`).
pub const OPEN_FILE: &str = "os://open-file";
/// (BOS-19) A start from outside asked for app `id` (`--open <id>`): the shell asks `os_take_open_request` and opens it.
pub const OPEN_REQUEST: &str = "os://open-request";
/// (PERSONAL-APPS-1) `{rid, id}`: an agent asked to install a personal app; the shell reads `os_personal_requests` and shows the prompt.
pub const PERSONAL_REQUEST: &str = "os://personal-request";
/// (REMOTE-APPROVE-1) `{rid, id, state, by, message}`: a paired phone answered a personal app prompt; the shell closes it.
pub const PERSONAL_ANSWERED: &str = "os://personal-answered";
/// (OS-INBOX-1) `{trouble, message}`: the reader of agents' requests is stuck or broken (`trouble` true) or works again (false); the shell shows `message`.
pub const INBOX_TROUBLE: &str = "os://inbox-trouble";
/// (COLL-SYNC-4) `{deviceId, slug}`: a paired phone asked to sync a collection; the shell reads `os_pc_collection_requests` and
/// shows the prompt.
pub const COLLECTION_REQUEST: &str = "os://collection-request";
/// (COLL-SYNC-4) `{deviceId, slug, state, by}`: a collection request was answered (on a phone, or on the PC); the prompt closes.
pub const COLLECTION_ANSWERED: &str = "os://collection-answered";
/// (CAL-AGENT-1) `{rid, id}`: an agent asked an app for a write action; the shell reads `os_action_requests` and shows the prompt.
pub const ACTION_REQUEST: &str = "os://action-request";
/// (CAL-AGENT-1) `{id}`: an action call waits for app `id`; the shell tells that app's frame (`os_app_action`).
pub const APP_ACTION: &str = "os://app-action";
/// `{id}` (the owner's rule: an agent's prompt "just pops up"): app `id`'s page is wanted to answer a call. The shell runs it in the
/// background (mounted, never shown, no focus taken); it is not `os://app-open`, which brings the app's window forward.
pub const APP_ENSURE: &str = "os://app-ensure";
/// (BOS-30) `{current, available: {version, notes} | null}`: a check of the OS's own feed finished (the Armory shows it).
pub const OS_UPDATE: &str = "os://os-update";

/// `{id, status, ms?, error?}` (BOS-31, developer builds only): a dev app started (`started`), restarted after its library changed
/// (`restarted`, `ms` from the change seen to ready) or did not start (`failed`, `error`; the watching goes on).
pub const DEV_APP: &str = "os://dev-app";
/// UPDATE-LIVE-1: an app was updated, `{id, from, to}`: the shell closes its view and opens it again on the new version.
pub const APP_UPDATED: &str = "os://app-updated";
/// OS-WINDOW-1 (WM-2): `{bos: 1, event: "os_win", id, wid, change, ...}` to the owning app's windows only (the shell, `app-<id>` and its
/// native `win-<id>-<n>`). `change` is `state` (`state`, `bounds`), `closed` or `focus` (`z`, `state`). The shell forwards it to that app's
/// frames without `id`.
pub const WIN: &str = "os://win";
/// SVC-APP-2: the OS keystore's status (`os_keystore_status`'s answer) after it was created, unlocked, locked (Lock now, the idle
/// lock, the OS session locking) or its settings changed. The shell's lock indicator follows it.
pub const KEYSTORE: &str = "os://keystore";
/// OS-GAP-NET-1: an app asks to connect to an origin (`net.request_origin`): `{rid, id, name, origin, local, insecure, reason}`.
/// The shell shows its own sheet and answers with `os_net_origin_answer`.
pub const NET_ORIGIN_REQUEST: &str = "os://net-origin-request";
/// OS-GAP-NET-1: origin prompt `rid` ended without an answer from the sheet (it timed out): `{rid}`. The shell closes it.
pub const NET_ORIGIN_ANSWERED: &str = "os://net-origin-answered";
/// OS-ASK-QUEUE-5: a request arrived in the OS queue (`{id, poster, title, body, fields, ...}`, never a value). The shell opens its
/// ask window (or adds to it) and answers with `os_ask_reply`.
pub const ASK_REQUEST: &str = "os://ask-request";
/// OS-ASK-QUEUE-5: request `{id}` closed (answered, declined or withdrawn by its asker). The shell drops it from the window.
pub const ASK_CLOSED: &str = "os://ask-closed";
/// OS-GAP-NET-1: the OS's timer woke app `id` for its schedule `name` (`schedule.every`): `{id, name}`. The shell tells that app's
/// frames `{bos: 1, event: "os_schedule", name}`.
pub const APP_WAKE: &str = "os://app-wake";
/// OS-GAP-NET-1: the network changed (an address came or went, SOURCES-LIVE-1's watch): `{changed: true}`. Every app frame hears
/// `{bos: 1, event: "os_network", changed: true}`.
pub const NETWORK: &str = "os://network";
/// SVC-APP-2: an app asks the person to unlock (or create) the OS keystore (`keystore.unlock_prompt`): `{id, name, reason}`. The
/// shell shows its own sheet.
pub const KEYSTORE_REQUEST: &str = "os://keystore-request";
/// KEYS-UI-1: a release job asks for a signature: `{rid}`. The shell opens Settings, where the Signing keys page shows it.
pub const SIGNING_REQUEST: &str = "os://signing-request";
/// SVC-APP-2: the OS session locked or unlocked: `{locked}`. Each app's page hears it as `os_session`.
pub const SESSION: &str = "os://session";
