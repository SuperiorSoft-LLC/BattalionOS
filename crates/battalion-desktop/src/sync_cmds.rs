// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-7: the shell's Settings > Sync calls (`os_sync_*`), generic over every collection. WEB-1: each is a one-line adapter
//! over the transport-neutral shell table (`battalion_host::shell`), where the bodies below moved unchanged. Thin. MOD-SYNC-1: every sync
//! step goes over the OS bus to the `sync.` module (`Host::sync`), never to the engine's functions; the PC's consent switches
//! stay `PcRepo`'s. Answers plain JSON. Shell window only. UR-FIX-3: every call is for the signed-in user (`Host::sync_bus`), and
//! what is read here beside the bus (sync settings, the activity log, migrations, field labels) is read from their home
//! (`Host::user_paths`); the pairings and the PC's share switch and consents are the machine's (`pc_repo`, owner-managed).

use crate::commands::shell_call;
use crate::host::Host;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tauri::{State, WebviewWindow};

type R<T> = Result<T, String>;

/// What Settings > Sync shows: `phone` (this device's links to paired PCs), `pc` (the share switch and each paired phone's
/// consents, with the device name) and `migrations` (the one-time migration records that need a pick).
#[tauri::command]
pub async fn os_sync_status(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_sync_status", json!({})).await
}

/// The PC's "Sync app data with my phone" switch.
#[tauri::command]
pub async fn os_sync_set_share(window: WebviewWindow, host: State<'_, Host>, on: bool) -> R<Value> {
    shell_call(&window, &host, "os_sync_set_share", json!({"on": on})).await
}

/// One collection with one device on or off. `side` is `"phone"` (this device's link to PC `device`) or `"pc"` (a paired phone).
#[tauri::command]
pub async fn os_sync_set(window: WebviewWindow, host: State<'_, Host>, side: String, device: String, slug: String, on: bool, app_id: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_sync_set", json!({"side": side, "device": device, "slug": slug, "on": on, "appId": app_id})).await
}

/// The phone's answer to the consent sheet "<App> wants your PC's <title>. Sync <title> with <PC>?": Allow asks the PC, Not now is kept.
#[tauri::command]
pub async fn os_sync_consent(window: WebviewWindow, host: State<'_, Host>, pc: String, slug: String, app_id: String, allow: bool) -> R<Value> {
    shell_call(&window, &host, "os_sync_consent", json!({"pc": pc, "slug": slug, "appId": app_id, "allow": allow})).await
}

/// The phone's consent sheet entries for an app that just opened: `[{pc, pcName, slug, title, appId, text}]`.
#[tauri::command]
pub async fn os_sync_sheet(window: WebviewWindow, host: State<'_, Host>, app_id: String, app_name: String) -> R<Value> {
    shell_call(&window, &host, "os_sync_sheet", json!({"appId": app_id, "appName": app_name})).await
}

/// "Sync now": every linked collection, or only `slug`, ignoring the back-off. Answers each round's outcome as text.
#[tauri::command]
pub async fn os_sync_now(window: WebviewWindow, host: State<'_, Host>, slug: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_sync_now", json!({"slug": slug})).await
}

/// The records of `slug` that need a pick against `peer`: `[{id, mine, theirs, labels}]`.
#[tauri::command]
pub async fn os_sync_conflicts(window: WebviewWindow, host: State<'_, Host>, peer: String, slug: String) -> R<Value> {
    shell_call(&window, &host, "os_sync_conflicts", json!({"peer": peer, "slug": slug})).await
}

/// The person's pick for record `id`: `pick` is `this` | `other` | `both` | `fields` (then `fields` maps a field to `this` | `other`).
#[tauri::command]
pub async fn os_sync_resolve(window: WebviewWindow, host: State<'_, Host>, peer: String, slug: String, id: String, pick: String, fields: Option<BTreeMap<String, String>>) -> R<Value> {
    shell_call(&window, &host, "os_sync_resolve", json!({"peer": peer, "slug": slug, "id": id, "pick": pick, "fields": fields})).await
}

/// The deleted records of `slug` with their last version: `[{id, values}]`.
#[tauri::command]
pub async fn os_sync_deleted(window: WebviewWindow, host: State<'_, Host>, slug: String) -> R<Value> {
    shell_call(&window, &host, "os_sync_deleted", json!({"slug": slug})).await
}

/// Restore deleted record `id` of `slug` (a new rev; the next round carries it to the other device).
#[tauri::command]
pub async fn os_sync_restore(window: WebviewWindow, host: State<'_, Host>, slug: String, id: String) -> R<Value> {
    shell_call(&window, &host, "os_sync_restore", json!({"slug": slug, "id": id})).await
}
