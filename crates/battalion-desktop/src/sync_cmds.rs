// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-7: the shell's Settings > Sync calls (`os_sync_*`), generic over every collection. Thin. MOD-SYNC-1: every sync
//! step goes over the OS bus to the `sync.` module (`Host::sync`), never to the engine's functions; the PC's consent switches
//! stay `PcRepo`'s. Answers plain JSON. Shell window only. UR-FIX-3: every call is for the signed-in user (`Host::sync_bus`), and
//! what is read here beside the bus (sync settings, the activity log, migrations, field labels) is read from their home
//! (`Host::user_paths`); the pairings and the PC's share switch and consents are the machine's (`pc_repo`, owner-managed).

use crate::access::authorize_shell;
use crate::host::Host;
use battalion_host::paths::Paths;
use battalion_host::collsync;
use battalion_host::collsync::module::registry_arg;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tauri::{State, WebviewWindow};

type R<T> = Result<T, String>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

/// A `sync.*` refusal as the shell's error text: the message alone (a `pc` refusal carries the transport error as before).
fn text(e: battalion_host::caps::CapError) -> String {
    e.message
}

/// field key -> label, from the collection's `collection.json` (`fields` as a list of `{key|name, label}` or a map key -> `{label}`).
fn labels(paths: &Paths, slug: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(fs) = battalion_host::fs::open_for(paths) else { return out };
    let path = fs.root().join("Collections").join(slug).join("collection.json");
    let Some(def) = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return out };
    let label_of = |v: &Value| v.get("label").and_then(Value::as_str).map(str::to_string);
    match def.get("fields") {
        Some(Value::Array(a)) => {
            for f in a {
                if let (Some(k), Some(l)) = (f.get("key").or_else(|| f.get("name")).and_then(Value::as_str), label_of(f)) {
                    out.insert(k.to_string(), l);
                }
            }
        }
        Some(Value::Object(m)) => {
            for (k, f) in m {
                if let Some(l) = label_of(f) {
                    out.insert(k.clone(), l);
                }
            }
        }
        _ => {}
    }
    out
}

/// What Settings > Sync shows: `phone` (this device's links to paired PCs), `pc` (the share switch and each paired phone's
/// consents, with the device name) and `migrations` (the one-time migration records that need a pick).
#[tauri::command]
pub async fn os_sync_status(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_sync_status").map_err(|e| e.to_string())?;
    let (paths, armory, pc, bus) = (host.user_paths(), host.armory.clone(), host.pc_repo.clone(), host.sync_bus());
    blocking(move || {
        let registry = armory.collections().unwrap_or_default();
        let phone = bus.call("sync.status", json!({"registry": registry_arg(&registry)})).unwrap_or_else(|_| json!([]));
        let names: BTreeMap<String, String> = pc.devices().into_iter().map(|d| (d.id.clone(), d.name.clone())).collect();
        let consents: Vec<Value> = pc
            .collection_consents()
            .into_iter()
            .map(|c| {
                let title = registry.get(&c.slug).map(|x| x.title.clone()).unwrap_or_else(|| c.slug.clone());
                let name = names.get(&c.device_id).cloned().unwrap_or_else(|| c.device_id.clone());
                json!({"deviceId": c.device_id, "deviceName": name, "slug": c.slug, "title": title, "state": c.consent.state, "records": c.consent.records, "at": c.consent.at})
            })
            .collect();
        let migrations = std::fs::read(paths.sync_dir().join(collsync::MIGRATIONS)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(Value::Null);
        // COLL-SYNC-9: the migration records that still need a pick, per collection (the open conflicts on the migration link).
        let mut slugs: Vec<String> = migrations["done"].as_object().into_iter().flat_map(|apps| apps.values()).filter_map(Value::as_object).flat_map(|m| m.iter()).filter(|(_, d)| d["needPick"].as_array().map_or(false, |a| !a.is_empty())).map(|(s, _)| s.clone()).collect();
        slugs.sort();
        slugs.dedup();
        let migration_picks: Vec<Value> = slugs
            .into_iter()
            .filter_map(|slug| {
                let count = bus.call("sync.conflict_count", json!({"peer": collsync::MIGRATION_PEER, "slug": slug})).ok()?["count"].as_u64().unwrap_or(0);
                let title = registry.get(&slug).map(|x| x.title.clone()).unwrap_or_else(|| slug.clone());
                (count > 0).then(|| json!({"peer": collsync::MIGRATION_PEER, "slug": slug, "title": title, "conflicts": count}))
            })
            .collect();
        // SYNC-LIVE-1: Connections (each paired device, its client string, last seen, what it did last) and the activity log.
        let sync_on = collsync::Settings::load(&paths).enabled;
        let log = if sync_on { collsync::synclog::read(&paths) } else { Vec::new() };
        let recent = collsync::now_ms().saturating_sub(30_000);
        let connections: Vec<Value> = if sync_on {
            pc.devices()
                .into_iter()
                .map(|d| {
                    let doing = log.iter().rev().find(|l| l["device"] == d.id.as_str() && l["at"].as_u64().unwrap_or(0) >= recent && (l["kind"] == "pull" || l["kind"] == "push")).map(|l| format!("{}ing {}", l["kind"].as_str().unwrap_or(""), l["slug"].as_str().unwrap_or("")));
                    json!({"id": d.id, "name": d.name, "client": d.client, "lastSeen": d.last_seen, "doing": doing})
                })
                .collect()
        } else {
            Vec::new()
        };
        json!({"enabled": sync_on, "connections": connections, "log": log, "phone": phone, "pc": {"share": pc.share().collections, "consents": consents}, "migrations": migrations, "migrationPicks": migration_picks})
    })
    .await
}

/// The PC's "Sync app data with my phone" switch.
#[tauri::command]
pub async fn os_sync_set_share(window: WebviewWindow, host: State<'_, Host>, on: bool) -> R<Value> {
    authorize_shell(window.label(), "os_sync_set_share").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    blocking(move || pc.set_collections(on).map(|_| json!({"on": on})).map_err(|e| e.to_string())).await?
}

/// One collection with one device on or off. `side` is `"phone"` (this device's link to PC `device`) or `"pc"` (a paired phone).
#[tauri::command]
pub async fn os_sync_set(window: WebviewWindow, host: State<'_, Host>, side: String, device: String, slug: String, on: bool, app_id: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_sync_set").map_err(|e| e.to_string())?;
    let (pc, bus) = (host.pc_repo.clone(), host.sync_bus());
    blocking(move || match (side.as_str(), on) {
        ("pc", on) => pc.set_collection(&device, &slug, on).map(|s| json!({"state": s})).map_err(|e| e.to_string()),
        (_, true) => bus.call("sync.request_again", json!({"pc": device, "slug": slug, "appId": app_id.unwrap_or_default()})).map_err(text),
        (_, false) => bus.call("sync.turn_off", json!({"pc": device, "slug": slug})).map_err(text),
    })
    .await?
}

/// The phone's answer to the consent sheet "<App> wants your PC's <title>. Sync <title> with <PC>?": Allow asks the PC, Not now is kept.
#[tauri::command]
pub async fn os_sync_consent(window: WebviewWindow, host: State<'_, Host>, pc: String, slug: String, app_id: String, allow: bool) -> R<Value> {
    authorize_shell(window.label(), "os_sync_consent").map_err(|e| e.to_string())?;
    let bus = host.sync_bus();
    blocking(move || {
        if allow {
            bus.call("sync.request_again", json!({"pc": pc, "slug": slug, "appId": app_id})).map_err(text)
        } else {
            bus.call("sync.not_now", json!({"pc": pc, "slug": slug})).map_err(text)
        }
    })
    .await?
}

/// The phone's consent sheet entries for an app that just opened: `[{pc, pcName, slug, title, appId, text}]`.
#[tauri::command]
pub async fn os_sync_sheet(window: WebviewWindow, host: State<'_, Host>, app_id: String, app_name: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_sheet").map_err(|e| e.to_string())?;
    let (armory, bus) = (host.armory.clone(), host.sync_bus());
    blocking(move || {
        let registry = armory.collections().unwrap_or_default();
        let open = bus.call("sync.on_app_open", json!({"registry": registry_arg(&registry), "appId": app_id, "appName": app_name})).unwrap_or_default();
        json!(open["sheet"].as_array().into_iter().flatten().map(|s| json!({"pc": s["pc"], "pcName": s["pcName"], "slug": s["slug"], "title": s["title"], "appId": s["appId"], "text": s["text"]})).collect::<Vec<_>>())
    })
    .await
}

/// "Sync now": every linked collection, or only `slug`, ignoring the back-off. Answers each round's outcome as text.
#[tauri::command]
pub async fn os_sync_now(window: WebviewWindow, host: State<'_, Host>, slug: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_sync_now").map_err(|e| e.to_string())?;
    let bus = host.sync_bus();
    blocking(move || json!(bus.call("sync.now", json!({"slug": slug})).ok().and_then(|v| v.as_array().map(Vec::len)).unwrap_or(0))).await
}

/// The records of `slug` that need a pick against `peer`: `[{id, mine, theirs, labels}]`.
#[tauri::command]
pub async fn os_sync_conflicts(window: WebviewWindow, host: State<'_, Host>, peer: String, slug: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_conflicts").map_err(|e| e.to_string())?;
    let (h, bus) = (host.user_paths(), host.sync_bus());
    blocking(move || {
        let open = bus.call("sync.conflicts", json!({"peer": peer, "slug": slug})).map_err(text)?;
        let names = labels(&h, &slug);
        let out: Vec<Value> = open.as_array().into_iter().flatten().map(|c| json!({"id": c["id"], "mine": c["mine"], "theirs": c["theirs"], "labels": names})).collect();
        Ok(json!(out))
    })
    .await?
}

/// The person's pick for record `id`: `pick` is `this` | `other` | `both` | `fields` (then `fields` maps a field to `this` | `other`).
#[tauri::command]
pub async fn os_sync_resolve(window: WebviewWindow, host: State<'_, Host>, peer: String, slug: String, id: String, pick: String, fields: Option<BTreeMap<String, String>>) -> R<Value> {
    authorize_shell(window.label(), "os_sync_resolve").map_err(|e| e.to_string())?;
    let bus = host.sync_bus();
    blocking(move || bus.call("sync.resolve", json!({"peer": peer, "slug": slug, "id": id, "pick": pick, "fields": fields.unwrap_or_default()})).map_err(text))
    .await?
}

/// The deleted records of `slug` with their last version: `[{id, values}]`.
#[tauri::command]
pub async fn os_sync_deleted(window: WebviewWindow, host: State<'_, Host>, slug: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_deleted").map_err(|e| e.to_string())?;
    let bus = host.sync_bus();
    blocking(move || bus.call("sync.deleted", json!({"slug": slug})).map_err(text))
    .await?
}

/// Restore deleted record `id` of `slug` (a new rev; the next round carries it to the other device).
#[tauri::command]
pub async fn os_sync_restore(window: WebviewWindow, host: State<'_, Host>, slug: String, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_restore").map_err(|e| e.to_string())?;
    let bus = host.sync_bus();
    blocking(move || bus.call("sync.restore", json!({"slug": slug, "id": id})).map_err(text))
    .await?
}
