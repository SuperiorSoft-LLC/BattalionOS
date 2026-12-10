// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-7: the shell's Settings > Sync calls (`os_sync_*`), generic over every collection. Thin: each runs the host's own
//! function (`pcsync`, `collsync::{resolve, restore, deleted}`, the PC's `PcRepo`) and answers plain JSON. Shell window only.

use crate::access::authorize_shell;
use crate::host::Host;
use battalion_host::paths::Paths;
use battalion_host::armory::pcsync;
use battalion_host::collsync::{self, FileReplica, Pick, Replica, Side};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tauri::{State, WebviewWindow};

type R<T> = Result<T, String>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

fn replica(paths: &Paths, slug: &str) -> R<FileReplica> {
    if !collsync::safe_slug(slug) {
        return Err(format!("'{slug}' is not a collection name"));
    }
    let root = battalion_host::fs::Fs::open(paths).map_err(|e| e.to_string())?.root().to_path_buf();
    FileReplica::for_collection(paths, &root, slug, collsync::Settings::load(paths), false).map_err(|e| e.to_string())
}

/// field key -> label, from the collection's `collection.json` (`fields` as a list of `{key|name, label}` or a map key -> `{label}`).
fn labels(paths: &Paths, slug: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(fs) = battalion_host::fs::Fs::open(paths) else { return out };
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
    let (paths, armory, pc) = (host.paths.clone(), host.armory.clone(), host.pc_repo.clone());
    blocking(move || {
        let registry = armory.collections().unwrap_or_default();
        let phone = pcsync::status(&paths, &registry);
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
        let migrations = std::fs::read(paths.root().join("sync").join(collsync::MIGRATIONS)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(Value::Null);
        // COLL-SYNC-9: the migration records that still need a pick, per collection (the open conflicts on the migration link).
        let mut slugs: Vec<String> = migrations["done"].as_object().into_iter().flat_map(|apps| apps.values()).filter_map(Value::as_object).flat_map(|m| m.iter()).filter(|(_, d)| d["needPick"].as_array().map_or(false, |a| !a.is_empty())).map(|(s, _)| s.clone()).collect();
        slugs.sort();
        slugs.dedup();
        let migration_picks: Vec<Value> = slugs
            .into_iter()
            .filter_map(|slug| {
                let count = replica(&paths, &slug).ok()?.link(collsync::MIGRATION_PEER).conflicts.len();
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
    let (paths, pc) = (host.paths.clone(), host.pc_repo.clone());
    blocking(move || match (side.as_str(), on) {
        ("pc", on) => pc.set_collection(&device, &slug, on).map(|s| json!({"state": s})).map_err(|e| e.to_string()),
        (_, true) => pcsync::request_again(&paths, &device, &slug, &app_id.unwrap_or_default()).map(|s| json!({"state": s})).map_err(|e| format!("{e:?}")),
        (_, false) => {
            pcsync::turn_off(&paths, &device, &slug);
            Ok(json!({"state": pcsync::OFF}))
        }
    })
    .await?
}

/// The phone's answer to the consent sheet "<App> wants your PC's <title>. Sync <title> with <PC>?": Allow asks the PC, Not now is kept.
#[tauri::command]
pub async fn os_sync_consent(window: WebviewWindow, host: State<'_, Host>, pc: String, slug: String, app_id: String, allow: bool) -> R<Value> {
    authorize_shell(window.label(), "os_sync_consent").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    blocking(move || {
        if allow {
            pcsync::request_again(&paths, &pc, &slug, &app_id).map(|s| json!({"state": s})).map_err(|e| format!("{e:?}"))
        } else {
            pcsync::not_now(&paths, &pc, &slug);
            Ok(json!({"state": pcsync::NOT_NOW}))
        }
    })
    .await?
}

/// The phone's consent sheet entries for an app that just opened: `[{pc, pcName, slug, title, appId, text}]`.
#[tauri::command]
pub async fn os_sync_sheet(window: WebviewWindow, host: State<'_, Host>, app_id: String, app_name: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_sheet").map_err(|e| e.to_string())?;
    let (paths, armory) = (host.paths.clone(), host.armory.clone());
    blocking(move || {
        let registry = armory.collections().unwrap_or_default();
        let open = pcsync::on_app_open(&paths, &registry, &app_id, &app_name, collsync::now_ms());
        json!(open.sheet.iter().map(|s| json!({"pc": s.pc, "pcName": s.pc_name, "slug": s.slug, "title": s.title, "appId": s.app_id, "text": s.text})).collect::<Vec<_>>())
    })
    .await
}

/// "Sync now": every linked collection, or only `slug`, ignoring the back-off. Answers each round's outcome as text.
#[tauri::command]
pub async fn os_sync_now(window: WebviewWindow, host: State<'_, Host>, slug: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_sync_now").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    blocking(move || json!(pcsync::sync_now(&paths, slug.as_deref(), collsync::now_ms()).len())).await
}

/// The records of `slug` that need a pick against `peer`: `[{id, mine, theirs, labels}]`.
#[tauri::command]
pub async fn os_sync_conflicts(window: WebviewWindow, host: State<'_, Host>, peer: String, slug: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_conflicts").map_err(|e| e.to_string())?;
    let h = host.paths.clone();
    blocking(move || {
        let mut r = replica(&h, &slug)?;
        let open = r.link(&peer).conflicts.clone();
        let names = labels(&h, &slug);
        let mut out = Vec::new();
        for (id, c) in open {
            let mine = r.version(&id, &c.mine).map_err(|e| e.to_string())?.and_then(|d| d.values);
            let theirs = r.version(&id, &c.theirs).map_err(|e| e.to_string())?.and_then(|d| d.values);
            out.push(json!({"id": id, "mine": mine, "theirs": theirs, "labels": names}));
        }
        Ok(json!(out))
    })
    .await?
}

/// The person's pick for record `id`: `pick` is `this` | `other` | `both` | `fields` (then `fields` maps a field to `this` | `other`).
#[tauri::command]
pub async fn os_sync_resolve(window: WebviewWindow, host: State<'_, Host>, peer: String, slug: String, id: String, pick: String, fields: Option<BTreeMap<String, String>>) -> R<Value> {
    authorize_shell(window.label(), "os_sync_resolve").map_err(|e| e.to_string())?;
    let h = host.paths.clone();
    blocking(move || {
        let pick = match pick.as_str() {
            "this" => Pick::This,
            "other" => Pick::Other,
            "both" => Pick::Both,
            "fields" => Pick::Fields(fields.unwrap_or_default().into_iter().map(|(k, v)| (k, if v == "other" { Side::Other } else { Side::This })).collect()),
            x => return Err(format!("'{x}' is not a pick")),
        };
        let mut r = replica(&h, &slug)?;
        let copy = collsync::resolve(&mut r, &peer, &id, pick).map_err(|e| e.to_string())?;
        Ok(json!({"copy": copy}))
    })
    .await?
}

/// The deleted records of `slug` with their last version: `[{id, values}]`.
#[tauri::command]
pub async fn os_sync_deleted(window: WebviewWindow, host: State<'_, Host>, slug: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_deleted").map_err(|e| e.to_string())?;
    let h = host.paths.clone();
    blocking(move || {
        let mut r = replica(&h, &slug)?;
        let docs = collsync::deleted(&mut r).map_err(|e| e.to_string())?;
        Ok(json!(docs.into_iter().map(|d| json!({"id": d.id, "values": d.values})).collect::<Vec<_>>()))
    })
    .await?
}

/// Restore deleted record `id` of `slug` (a new rev; the next round carries it to the other device).
#[tauri::command]
pub async fn os_sync_restore(window: WebviewWindow, host: State<'_, Host>, slug: String, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_sync_restore").map_err(|e| e.to_string())?;
    let h = host.paths.clone();
    blocking(move || {
        let mut r = replica(&h, &slug)?;
        collsync::restore(&mut r, &id).map(|d| json!({"id": d.id, "rev": d.rev})).map_err(|e| e.to_string())
    })
    .await?
}
