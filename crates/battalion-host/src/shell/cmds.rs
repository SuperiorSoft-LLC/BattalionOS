// SPDX-License-Identifier: MPL-2.0
//! WEB-1: the bodies of the window-independent `os_*` commands, moved from `battalion-desktop/src/commands.rs` and
//! `sync_cmds.rs` with no change of behaviour: the same checks, the same answers, the same error texts. Each body checks its caller
//! first ([`super::access`]), reading the principal and label from the [`ShellCtx`] (the desktop fills them from the session and the
//! calling webview, as the Tauri commands did). Blocking work runs inline: the caller runs the whole call off its UI thread.
//!
//! A body is named after its command, so the source guards that read a command's checks as text find them here.

use super::access::{app_label, authorize_app_read, authorize_frame, authorize_os, authorize_shell};
use super::{Body, ShellApi, ShellCtx, ShellError, SourcesChanged};
use crate::armory::info::catalog_icon;
use crate::collsync;
use crate::collsync::module::registry_arg;
use crate::paths::Paths;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type R = Result<Value, ShellError>;

/// The command table: every command [`ShellApi::call`] serves.
pub(crate) const TABLE: &[(&str, Body)] = &[
    ("os_app_status", os_app_status),
    ("os_app_health", os_app_health),
    ("os_open_with_defaults", os_open_with_defaults),
    ("os_fs_info", os_fs_info),
    ("os_frame_store", os_frame_store),
    ("os_catalog", os_catalog),
    ("os_take_open_request", os_take_open_request),
    ("os_take_os_notices", os_take_os_notices),
    ("os_login_status", os_login_status),
    ("os_login_set", os_login_set),
    ("os_login_password_set", os_login_password_set),
    ("os_users_list", os_users_list),
    ("os_users_add", os_users_add),
    ("os_users_remove", os_users_remove),
    ("os_users_set_role", os_users_set_role),
    ("os_users_password_set", os_users_password_set),
    ("os_users_backups_list", os_users_backups_list),
    ("os_users_backup_delete", os_users_backup_delete),
    ("os_guest_set", os_guest_set),
    ("os_take_first_run_notice", os_take_first_run_notice),
    ("os_auto_update_get", os_auto_update_get),
    ("os_auto_update_set", os_auto_update_set),
    ("os_local_repos", os_local_repos),
    ("os_local_repo_add", os_local_repo_add),
    ("os_local_repo_rename", os_local_repo_rename),
    ("os_local_repo_remove", os_local_repo_remove),
    ("os_pc_repo_status", os_pc_repo_status),
    ("os_pc_repo_set", os_pc_repo_set),
    ("os_pc_repo_pair", os_pc_repo_pair),
    ("os_pc_repo_pair_cancel", os_pc_repo_pair_cancel),
    ("os_pc_repo_devices", os_pc_repo_devices),
    ("os_pc_repo_revoke", os_pc_repo_revoke),
    ("os_pc_repo_reset", os_pc_repo_reset),
    ("os_pc_repo_notices", os_pc_repo_notices),
    ("os_pc_repo_test_notice", os_pc_repo_test_notice),
    ("os_pc_repo_device_approve", os_pc_repo_device_approve),
    ("os_pc_repo_approvals", os_pc_repo_approvals),
    ("os_pc_approvals", os_pc_approvals),
    ("os_pc_approval_answer", os_pc_approval_answer),
    ("os_pc_sources", os_pc_sources),
    ("os_developer_installs", os_developer_installs),
    ("os_pc_pair_check", os_pc_pair_check),
    ("os_pc_pair", os_pc_pair),
    ("os_pc_unpair", os_pc_unpair),
    ("os_pc_collection_requests", os_pc_collection_requests),
    ("os_action_requests", os_action_requests),
    ("os_frame_action_take", os_frame_action_take),
    ("os_personal_requests", os_personal_requests),
    ("os_keystore_status", os_keystore_status),
    ("os_frame_cap", os_frame_cap),
    ("os_net_grants", os_net_grants),
    ("os_net_grant_revoke", os_net_grant_revoke),
    ("os_path_get", os_path_get),
    ("os_path_set_folders", os_path_set_folders),
    ("os_path_outside_terminals", os_path_outside_terminals),
    // COLL-SYNC-7: Settings > Sync (was sync_cmds.rs).
    ("os_sync_status", os_sync_status),
    ("os_sync_set_share", os_sync_set_share),
    ("os_sync_set", os_sync_set),
    ("os_sync_consent", os_sync_consent),
    ("os_sync_sheet", os_sync_sheet),
    ("os_sync_now", os_sync_now),
    ("os_sync_conflicts", os_sync_conflicts),
    ("os_sync_resolve", os_sync_resolve),
    ("os_sync_deleted", os_sync_deleted),
    ("os_sync_restore", os_sync_restore),
];

// ---- arguments ---------------------------------------------------------------------------------------------------------

/// Named argument `k` (missing = `null`, so an `Option` reads as `None`).
fn arg<T: DeserializeOwned>(a: &Value, k: &str) -> Result<T, ShellError> {
    serde_json::from_value(a.get(k).cloned().unwrap_or(Value::Null)).map_err(|e| ShellError::new("bad_args", format!("argument '{k}': {e}")))
}

/// Named string argument `k`, moved out of the arguments (a secret is never copied).
fn take_string(a: &mut Value, k: &str) -> Result<String, ShellError> {
    match a.get_mut(k).map(Value::take) {
        Some(Value::String(s)) => Ok(s),
        _ => Err(ShellError::new("bad_args", format!("argument '{k}': a string is needed"))),
    }
}

/// [`take_string`] for an optional argument.
fn take_opt_string(a: &mut Value, k: &str) -> Result<Option<String>, ShellError> {
    match a.get_mut(k).map(Value::take) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        _ => Err(ShellError::new("bad_args", format!("argument '{k}': a string is needed"))),
    }
}

/// The caller's own home rows (UR-FIX-2): what `Host::user_paths` gave for the signed-in person.
fn user_paths(api: &ShellApi, ctx: &ShellCtx) -> Paths {
    ctx.principal.scoped(&api.core.paths)
}

fn status_json(s: &crate::supervisor::AppStatus) -> Value {
    json!({"id": s.id, "state": s.state, "pid": s.pid, "url": s.url, "paused": s.paused, "restarts": s.restarts, "lastError": s.last_error})
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ---- apps ----------------------------------------------------------------------------------------------------------------

fn os_app_status(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_app_read(&ctx.label, &id)?;
    let s = api.core.sup.status(&id).map_err(|e| e.to_string())?;
    Ok(status_json(&s))
}

fn os_app_health(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_app_read(&ctx.label, &id)?;
    let h = api.core.sup.health(&id).map_err(|e| e.to_string())?;
    Ok(json!(format!("{h:?}")))
}

fn os_open_with_defaults(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_open_with_defaults")?;
    let clear: Option<String> = arg(a, "clear")?;
    if let Some(ext) = clear {
        api.core.openwith("openwith.set", json!({"ext": ext, "app": Value::Null}))?;
    }
    Ok(api.core.openwith("openwith.defaults", json!({}))?)
}

fn os_fs_info(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_fs_info")?;
    let paths = user_paths(api, ctx);
    let fs = crate::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
    Ok(json!({"root": crate::fs::display(fs.root())}))
}

fn os_frame_store(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, cmd): (String, String) = (arg(a, "id")?, arg(a, "cmd")?);
    authorize_frame(&ctx.label, "os_frame_store", &id)?;
    app_label(&id)?;
    let cmd = crate::appstore::COMMANDS.iter().find(|c| **c == cmd).copied().ok_or_else(|| format!("'{cmd}' is not a store call"))?;
    let paths = user_paths(api, ctx);
    let args = a.get_mut("args").map(Value::take).unwrap_or(Value::Null);
    // Installed apps only: permissions_of fails for an id with no installed manifest.
    super::manifest::permissions_of(&paths, &id)?;
    let err = |e: crate::appstore::StoreError| format!("{e} [{}]", e.code());
    Ok(crate::appstore::AppStore::open(&paths, &id).map_err(err)?.call(cmd, &args).map_err(err)?)
}

fn os_frame_action_take(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_frame(&ctx.label, "os_frame_action_take", &id)?;
    app_label(&id)?;
    let calls: Vec<_> = api.core.armory.action_handed(&id).iter().map(|o| o.call()).collect();
    Ok(json!(calls))
}

fn os_frame_cap(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, cmd): (String, String) = (arg(a, "id")?, arg(a, "cmd")?);
    authorize_frame(&ctx.label, "os_frame_cap", &id)?;
    app_label(&id)?;
    let dispatch = api.core.cap_dispatch().ok_or_else(|| "the OS capabilities are not running on this device [unavailable]".to_string())?;
    let (paths, user) = (api.core.paths.clone(), ctx.principal.uid.clone());
    let args = a.get_mut("args").map(Value::take).unwrap_or(Value::Null);
    let permissions = super::manifest::permissions_of(&paths, &id)?;
    // UR-FIX-2: a page calls as the signed-in user (their vault, Files, ssh keys), as their process part does.
    let caller = crate::caps::Caller { id, permissions, user };
    Ok(dispatch.page_call(&caller, &cmd, &args).map_err(|e| format!("{} [{}]", e.message, e.code))?)
}

fn os_take_open_request(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_take_open_request")?;
    Ok(json!(api.core.open_request.lock().unwrap_or_else(|p| p.into_inner()).take()))
}

fn os_take_os_notices(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_take_os_notices")?;
    let texts = std::mem::take(&mut *api.core.own_notices.lock().unwrap_or_else(|p| p.into_inner()));
    Ok(Value::Array(texts.into_iter().map(|text| json!({"id": "", "app": "BattalionOS", "title": "BattalionOS recovered", "text": text, "tag": null, "route": null})).collect()))
}

fn os_take_first_run_notice(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_take_first_run_notice")?;
    Ok(json!(std::mem::take(&mut *api.core.first_run_notice.lock().unwrap_or_else(|p| p.into_inner()))))
}

fn os_action_requests(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_action_requests")?;
    Ok(json!(api.core.armory.action_pending()))
}

fn os_personal_requests(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_personal_requests")?;
    Ok(json!(api.core.armory.personal_pending()))
}

// ---- the Armory catalog ----------------------------------------------------------------------------------------------------

fn os_catalog(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_catalog")?;
    Ok(catalog(api)?)
}

/// `stable` when the app has it, else its first channel.
fn default_channel(app: &battalion_app_api::CatalogApp) -> &str {
    crate::armory::default_channel(app)
}

/// The body of `os_catalog` (and `os_armory_catalog`).
pub fn catalog(api: &ShellApi) -> Result<Value, String> {
    let a = &api.core.armory;
    // The offered version needs each app's feed: a feed that cannot be read is just "no version".
    let (l, offered, switches, extra) = (|| {
        let l = a.catalog()?;
        // AND-2: and whether this device can install it (the catalog's `platforms`, else the feed's packages), with the reason.
        // LOCAL-REPO-1: an app a local repo publishes on another channel only is offered on that channel.
        // APP-COMPAT-1: and whether this OS can run the offered version.
        let offered: Vec<(crate::armory::Offer, Option<battalion_app_api::Compat>)> = l.apps.iter().map(|e| a.offer_full(e, default_channel(&e.app))).collect();
        // DEV-INSTALL-1: a test app from a paired PC's local repo: the fingerprint of its own publisher key, for the confirm.
        let test_keys: Vec<Option<String>> = l.apps.iter().map(|e| a.pc_test_key(e)).collect();
        // KEY-MISMATCH-UPDATE-1: each installed app's sources. Reading them also caches the pinned publisher's feed when another
        // source's entry is the listed one, so "Update" is that publisher's. The other keys' offers are "Test version" switches.
        let switches: BTreeMap<String, Vec<crate::armory::SourceOffer>> =
            a.installed_offers(&l).into_iter().map(|(id, o)| (id, o.into_iter().filter(|o| !o.same_key).collect::<Vec<_>>())).filter(|(_, o)| !o.is_empty()).collect();
        // APP-COMPAT-1: each installed app's newer local builds ("Update x (local build: <repo>)") and its origin / release.
        let local_builds = a.local_builds(&l);
        let origins: BTreeMap<String, crate::armory::origin::OriginView> = a.installed().unwrap_or_default().into_iter().filter_map(|x| a.origin_view(&x.id, &l).map(|v| (x.id, v))).collect();
        let os = json!({"version": a.os_version_text(), "apis": battalion_app_api::OS_APIS.iter().map(|x| json!({"api": x.name, "version": x.version, "oldest": x.oldest})).collect::<Vec<_>>()});
        Ok::<_, crate::armory::ArmoryError>((l, offered.into_iter().zip(test_keys).collect::<Vec<_>>(), switches, json!({"localBuilds": local_builds, "origins": origins, "os": os})))
    })()
    .map_err(|e| e.to_string())?;
    let mut out = catalog_json(&l, offered, a.settings().max_screenshots);
    // KEY-MISMATCH-UPDATE-1: {id: [{source, fromLocalRepo, channel, version, newer, sameKey: false, fingerprint, unavailable}]}
    out["switches"] = json!(switches);
    // APP-COMPAT-1: {id: [SourceOffer with compat, trusted]}, {id: {origin, release}}, {version, apis: [{api, version, oldest}]}
    out["localBuilds"] = extra["localBuilds"].clone();
    out["origins"] = extra["origins"].clone();
    out["os"] = extra["os"].clone();
    Ok(out)
}

/// The page's view of a listing: every catalog field and, from the offered feed, its version, notes and package size
/// (CATALOG-FIELDS-1). Urls the page would load (icon, screenshots, homepage) pass only as an inline image or https.
pub fn catalog_json(l: &crate::armory::Listing, offered: Vec<((crate::armory::Offer, Option<battalion_app_api::Compat>), Option<String>)>, max_screenshots: usize) -> Value {
    use crate::armory::info::{catalog_homepage, catalog_screenshots};
    json!({
        "apps": l.apps.iter().zip(offered).map(|(e, ((v, compat), test_key))| json!({
            "id": e.app.id, "name": e.app.name, "publisher": e.app.publisher, "summary": e.app.summary,
            "icon": catalog_icon(e.app.icon.as_deref()), "version": v.version, "unavailable": v.unavailable, "source": e.source, "compatible": e.compatible,
            "fromLocalRepo": e.from_local_repo, "label": e.from_local_repo.then_some(crate::armory::LOCAL_LABEL),
            // PCREPO-4: from a paired PC ("Your PC").
            "fromPc": e.source.starts_with(crate::armory::pcsource::PC_SOURCE_PREFIX),
            "category": e.app.category, "description": e.app.description,
            "screenshots": catalog_screenshots(e.app.screenshots.as_deref(), max_screenshots),
            "permissions": e.app.permissions, "license": e.app.license, "homepage": catalog_homepage(e.app.homepage.as_deref()),
            // A local repo offers what is in it (no channel to pick): `null`, as the Armory expects.
            "channels": (!e.from_local_repo).then(|| e.app.channels.keys().collect::<Vec<_>>()), "platforms": e.app.platforms,
            "notes": v.notes, "size": v.size,
            // OS-CATALOG-META-1: search words and a docs link, under the catalog's reader rules; `[]` and null when it does not say.
            "keywords": battalion_app_api::catalog::catalog_keywords(e.app.keywords.as_deref()), "docs": battalion_app_api::catalog::catalog_docs(e.app.docs.as_deref()),
            // BOS-CATALOG-TOOLS-1: from the offered feed, for a local repo as for a remote one; null when it does not say.
            "toolOnly": v.tool_only, "cli": v.cli,
            "testKey": test_key,
            // APP-COMPAT-1: {status: ok|legacy|needs, needs: [..]} of the offered version; null when its feed cannot be read.
            "compat": compat
        })).collect::<Vec<_>>(),
        "rejected": l.rejected, "sourceErrors": l.source_errors, "fromCache": l.from_cache, "pc": l.pc
    })
}

// ---- sign-in and people (UR-7, UR-8A) --------------------------------------------------------------------------------------

fn os_login_status(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_login_status")?;
    let c = &api.core;
    let users = crate::userreg::load_users(&c.paths.system()).map_err(|e| e.to_string())?;
    let who = &ctx.principal;
    let methods = crate::auth::methods(&c.paths, &c.auth, &users, &who.uid);
    Ok(json!({
        "enabled": users.login.enabled,
        "locked": c.login.lock().unwrap_or_else(|p| p.into_inner()).locked(),
        "user": who.uid.as_str(),
        "methods": methods,
        "providers": c.auth.ids(),
        "lockOnOsLock": users.login.lock_on_os_lock,
        "minPasswordChars": users.login.min_password_chars,
        "guestEnabled": users.login.guest_enabled,
    }))
}

fn os_login_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_login_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_login_set")?;
    let enabled: bool = arg(a, "enabled")?;
    let users = crate::auth::set_login(&api.core.paths, &crate::auth::Providers::shipped(), enabled).map_err(|e| e.to_string())?;
    crate::oslog::line(format!("login: turned {}", if users.login.enabled { "on" } else { "off" }));
    Ok(json!({ "enabled": users.login.enabled }))
}

fn os_login_password_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    use crate::auth::{self, Credential, Providers, PASSWORD};
    authorize_shell(&ctx.label, "os_login_password_set")?;
    let (paths, uid) = (api.core.paths.clone(), ctx.principal.uid.clone());
    let (password, current) = (Credential::secret(take_string(a, "password")?), take_opt_string(a, "current")?.map(Credential::secret));
    let ps = Providers::shipped();
    let users = crate::userreg::load_users(&paths.system()).map_err(|e| e.to_string())?;
    if auth::methods(&paths, &ps, &users, &uid).iter().any(|m| m == PASSWORD) {
        let cur = current.unwrap_or(Credential::None);
        auth::sign_in(&paths, &ps, &uid, PASSWORD, &cur, ctx.transport).map_err(|_| "the current password did not match".to_string())?;
    }
    auth::enroll(&paths, &ps, &uid, PASSWORD, &password).map_err(|e| e.to_string())?;
    Ok(Value::Null)
}

fn user_row(r: &crate::usermgmt::UserRow) -> Value {
    json!({ "id": r.id, "name": r.name, "role": r.role, "hasPassword": r.has_password })
}

fn os_users_list(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_users_list")?;
    authorize_os(&ctx.label, &ctx.principal, "os_users_list")?;
    let rows = crate::usermgmt::list(&api.core.paths, &crate::auth::Providers::shipped())?;
    Ok(Value::Array(rows.iter().map(user_row).collect()))
}

fn os_users_add(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_users_add")?;
    authorize_os(&ctx.label, &ctx.principal, "os_users_add")?;
    let (id, name, role): (String, String, String) = (arg(a, "id")?, arg(a, "name")?, arg(a, "role")?);
    let r = crate::usermgmt::add(&api.core.paths, &id, &name, &role, now_ms())?;
    crate::oslog::line(format!("users: added '{}' as {}", r.id, r.role));
    Ok(user_row(&r))
}

fn os_users_remove(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_users_remove")?;
    authorize_os(&ctx.label, &ctx.principal, "os_users_remove")?;
    let (id, wipe): (String, Option<bool>) = (arg(a, "id")?, arg(a, "wipe")?);
    let me = ctx.principal.uid.to_string();
    let line = format!("users: removed '{id}'");
    crate::usermgmt::remove(&api.core.paths, &crate::auth::Providers::shipped(), &id, wipe.unwrap_or(false), &me)?;
    crate::oslog::line(line);
    Ok(Value::Null)
}

fn os_users_set_role(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_users_set_role")?;
    authorize_os(&ctx.label, &ctx.principal, "os_users_set_role")?;
    let (id, role): (String, String) = (arg(a, "id")?, arg(a, "role")?);
    let line = format!("users: '{id}' is now {role}");
    crate::usermgmt::set_role(&api.core.paths, &id, &role)?;
    crate::oslog::line(line);
    Ok(Value::Null)
}

fn os_users_password_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_users_password_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_users_password_set")?;
    let id: String = arg(a, "id")?;
    let me = ctx.principal.uid.to_string();
    let line = format!("users: password set for '{id}'");
    let password = crate::auth::Credential::secret(take_string(a, "password")?);
    let crate::auth::Credential::Secret(pw) = &password else { return Err("no password given".into()) };
    crate::usermgmt::set_password(&api.core.paths, &crate::auth::Providers::shipped(), &me, &id, pw)?;
    crate::oslog::line(line);
    Ok(Value::Null)
}

fn os_users_backups_list(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_users_backups_list")?;
    authorize_os(&ctx.label, &ctx.principal, "os_users_backups_list")?;
    let rows = crate::usermgmt::backups_list(&api.core.paths)?;
    Ok(Value::Array(rows.into_iter().map(|r| json!({ "name": r.name, "timestamp": r.timestamp, "size": r.size })).collect()))
}

fn os_users_backup_delete(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_users_backup_delete")?;
    authorize_os(&ctx.label, &ctx.principal, "os_users_backup_delete")?;
    let name: String = arg(a, "name")?;
    let line = format!("users: deleted backup '{name}'");
    crate::usermgmt::backup_delete(&api.core.paths, &name)?;
    crate::oslog::line(line);
    Ok(Value::Null)
}

fn os_guest_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_guest_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_guest_set")?;
    let enabled: bool = arg(a, "enabled")?;
    let on = crate::usermgmt::set_guest(&api.core.paths, enabled)?;
    Ok(json!({ "guestEnabled": on }))
}

fn os_keystore_status(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_keystore_status")?;
    let vault = api.core.vault.for_user(&ctx.principal.uid);
    Ok(json!(vault.status()))
}

// ---- automatic updates -------------------------------------------------------------------------------------------------------

fn auto_update_json(a: &crate::armory::Armory) -> Value {
    let u = a.auto_update();
    json!({"os": u.os, "apps": u.apps, "quietStart": u.quiet_start, "quietEnd": u.quiet_end, "idleOnly": u.idle_only, "realHome": crate::armory::autoupdate::is_real_home(a.paths())})
}

fn os_auto_update_get(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_auto_update_get")?;
    Ok(auto_update_json(&api.core.armory))
}

fn os_auto_update_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_auto_update_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_auto_update_set")?;
    let (os, apps, quiet_start, quiet_end, idle_only): (Option<bool>, Option<bool>, Option<i64>, Option<i64>, Option<bool>) = (arg(a, "os")?, arg(a, "apps")?, arg(a, "quietStart")?, arg(a, "quietEnd")?, arg(a, "idleOnly")?);
    let a = &api.core.armory;
    let mut cur = a.auto_update();
    if let Some(v) = os {
        cur.os = v;
    }
    if let Some(v) = apps {
        cur.apps = v;
    }
    // -1 clears the quiet hours; a value outside 0..=23 is dropped by the store.
    if let (Some(s), Some(e)) = (quiet_start, quiet_end) {
        let h = |x: i64| u8::try_from(x).ok();
        cur.quiet_start = h(s);
        cur.quiet_end = h(e);
    }
    if let Some(v) = idle_only {
        cur.idle_only = v;
    }
    a.set_auto_update(cur).map_err(|e| e.to_string())?;
    Ok(auto_update_json(a))
}

// ---- LOCAL-REPO-1: local repos -------------------------------------------------------------------------------------------

pub fn repo_json(r: &crate::armory::LocalRepo) -> Value {
    json!({"name": r.name, "path": r.dir.display().to_string(), "registered": r.registered, "linked": r.link.is_some()})
}

fn os_local_repos(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_local_repos")?;
    Ok(local_repos(api))
}

/// The body of `os_local_repos` (and `os_armory_local_repos`).
pub fn local_repos(api: &ShellApi) -> Value {
    let repos = api.core.armory.local_repos();
    json!({"repos": repos.iter().map(repo_json).collect::<Vec<_>>(), "label": crate::armory::LOCAL_LABEL})
}

fn os_local_repo_add(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_local_repo_add")?;
    authorize_os(&ctx.label, &ctx.principal, "os_local_repo_add")?;
    Ok(local_repo_add(api, arg(a, "name")?)?)
}

/// The body of `os_local_repo_add` (and `os_armory_local_repo_add`).
pub fn local_repo_add(api: &ShellApi, name: String) -> Result<Value, String> {
    let r = api.core.armory.add_local_repo(&name).map_err(|e| e.to_string())?;
    api.hooks().sources_changed(SourcesChanged::Local);
    Ok(repo_json(&r))
}

fn os_local_repo_rename(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_local_repo_rename")?;
    authorize_os(&ctx.label, &ctx.principal, "os_local_repo_rename")?;
    Ok(local_repo_rename(api, arg(a, "name")?, arg(a, "newName")?)?)
}

/// The body of `os_local_repo_rename` (and `os_armory_local_repo_rename`).
pub fn local_repo_rename(api: &ShellApi, name: String, new_name: String) -> Result<Value, String> {
    let r = api.core.armory.rename_local_repo(&name, &new_name).map_err(|e| e.to_string())?;
    api.hooks().sources_changed(SourcesChanged::Local);
    Ok(repo_json(&r))
}

fn os_local_repo_remove(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_local_repo_remove")?;
    authorize_os(&ctx.label, &ctx.principal, "os_local_repo_remove")?;
    Ok(local_repo_remove(api, arg(a, "name")?)?)
}

/// The body of `os_local_repo_remove` (and `os_armory_local_repo_remove`).
pub fn local_repo_remove(api: &ShellApi, name: String) -> Result<Value, String> {
    api.core.armory.remove_local_repo(&name).map_err(|e| e.to_string())?;
    api.hooks().sources_changed(SourcesChanged::Local);
    Ok(json!({"ok": true}))
}

// ---- PCREPO-1/2: share "My apps" with paired phones ------------------------------------------------------------------------
// Shell-only commands (PCREPO-3 draws them in Settings > Your phone). Answers are the serialised pcrepo types (camelCase).

fn os_pc_repo_status(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_status")?;
    Ok(json!(api.core.pc_repo.status()))
}

fn os_pc_repo_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_repo_set")?;
    let (enabled, lan, local_repos): (bool, Option<bool>, Option<bool>) = (arg(a, "enabled")?, arg(a, "lan")?, arg(a, "localRepos")?);
    let pc = &api.core.pc_repo;
    let out = (|| {
        if let Some(on) = local_repos {
            pc.set_local_repos(on)?;
        }
        pc.set_sharing(enabled, lan.unwrap_or(false))
    })()
    .map_err(|e| e.to_string())?;
    Ok(json!(out))
}

fn os_pc_repo_pair(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_pair")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_repo_pair")?;
    Ok(json!(api.core.pc_repo.pair().map_err(|e| e.to_string())?))
}

fn os_pc_repo_pair_cancel(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_pair_cancel")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_repo_pair_cancel")?;
    api.core.pc_repo.cancel_pair();
    Ok(json!({"ok": true}))
}

fn os_pc_repo_devices(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_devices")?;
    Ok(json!({"devices": api.core.pc_repo.devices()}))
}

fn os_pc_repo_revoke(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_revoke")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_repo_revoke")?;
    let device_id: String = arg(a, "deviceId")?;
    let removed = api.core.pc_repo.revoke(&device_id).map_err(|e| e.to_string())?;
    Ok(json!({"removed": removed}))
}

fn os_pc_repo_reset(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_reset")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_repo_reset")?;
    Ok(json!(api.core.pc_repo.reset().map_err(|e| e.to_string())?))
}

fn os_pc_repo_notices(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_notices")?;
    let enabled: bool = arg(a, "enabled")?;
    Ok(json!(api.core.pc_repo.set_notices(enabled).map_err(|e| e.to_string())?))
}

fn os_pc_repo_test_notice(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_test_notice")?;
    let phones = api.core.pc_repo.send_test().map_err(|e| e.to_string())?;
    Ok(json!({"phones": phones}))
}

fn os_pc_repo_device_approve(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_device_approve")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_repo_device_approve")?;
    use crate::armory::pcrepo::approvals::Gate;
    let (device_id, enabled, kind): (String, bool, Option<String>) = (arg(a, "deviceId")?, arg(a, "enabled")?, arg(a, "kind")?);
    // OS-APPROVE-REMOTE-1: `kind` "requests" = "Approve app requests from this phone"; absent or "installs" = the install switch.
    let gate = match kind.as_deref() {
        None | Some("installs") => Gate::Installs,
        Some("requests") => Gate::Requests,
        Some(k) => return Err(format!("unknown approval switch '{k}' (installs or requests) [bad_args]").into()),
    };
    let found = api.core.pc_repo.set_device_gate(&device_id, gate, enabled).map_err(|e| e.to_string())?;
    if !found {
        return Err("no such paired phone [not_found]".into());
    }
    Ok(json!({"devices": api.core.pc_repo.devices()}))
}

fn os_pc_repo_approvals(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_repo_approvals")?;
    let pc = &api.core.pc_repo;
    let (pending, audit) = (pc.pending_approvals(), pc.approvals_audit(50));
    Ok(json!({"pending": pending, "audit": audit}))
}

fn os_pc_collection_requests(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_collection_requests")?;
    Ok(json!(api.core.pc_repo.collection_prompts()))
}

// ---- PCREPO-4: "Your PC", the phone's paired PC as an Armory source -----------------------------------------------------------

fn os_pc_approvals(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_approvals")?;
    Ok(json!(crate::armory::pcsource::fetch_pc_approvals(&api.core.paths)))
}

fn os_pc_approval_answer(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_approval_answer")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_approval_answer")?;
    let (pc, rid, approve): (String, String, bool) = (arg(a, "pc")?, arg(a, "rid")?, arg(a, "approve")?);
    use crate::armory::pcsource::{answer_pc_approval, fetch_pc_approvals};
    let paths = &api.core.paths;
    let req = fetch_pc_approvals(paths).requests.into_iter().find(|r| r.pc == pc && r.request.rid == rid).ok_or_else(|| "this request was already answered, on the PC or another phone".to_string())?;
    answer_pc_approval(paths, &pc, &req.request, approve).map_err(|e| e.to_string())?;
    Ok(json!({"state": "sent", "approve": approve, "name": req.request.name, "pcName": req.pc_name}))
}

fn os_pc_sources(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_sources")?;
    Ok(pc_sources(api))
}

/// The body of `os_pc_sources` (and `os_armory_pc_sources`).
pub fn pc_sources(api: &ShellApi) -> Value {
    let a = &api.core.armory;
    let (list, s, dev) = (a.pc_status(), crate::armory::PcRepoSettings::load(a.paths()), a.developer_installs());
    json!({"sources": list.iter().map(|l| json!(l)).collect::<Vec<_>>(), "autoUpdate": s.auto_update, "pollMinutes": s.poll_minutes, "developerInstalls": dev})
}

fn os_developer_installs(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_developer_installs")?;
    Ok(developer_installs(api, arg(a, "on")?)?)
}

/// The body of `os_developer_installs` (and `os_armory_developer_installs`).
pub fn developer_installs(api: &ShellApi, on: Option<bool>) -> Result<Value, String> {
    let a = &api.core.armory;
    let now = match on {
        Some(v) => a.set_developer_installs(v),
        None => Ok(a.developer_installs()),
    }
    .map_err(|e| e.to_string())?;
    if on.is_some() {
        // SOURCES-LIVE-1: the lists change with the switch; read them now.
        api.hooks().sources_changed(SourcesChanged::Resume);
    }
    Ok(json!({"on": now}))
}

fn os_pc_pair_check(_api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_pair_check")?;
    let payload: String = arg(a, "payload")?;
    Ok(pc_pair_check(&payload)?)
}

/// The body of `os_pc_pair_check` (and `os_armory_pc_pair_check`).
pub fn pc_pair_check(payload: &str) -> Result<Value, String> {
    let p = crate::armory::parse_pair(payload).map_err(|e| e.to_string())?;
    Ok(json!({"name": p.name, "endpoints": p.endpoints}))
}

fn os_pc_pair(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_pair")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_pair")?;
    Ok(pc_pair(api, arg(a, "payload")?, arg(a, "deviceName")?)?)
}

/// The body of `os_pc_pair` (and `os_armory_pc_pair`).
pub fn pc_pair(api: &ShellApi, payload: String, device_name: Option<String>) -> Result<Value, String> {
    let src = api.core.armory.pc_pair(&payload, device_name.as_deref().unwrap_or("Phone")).map_err(|e| e.to_string())?;
    Ok(json!({"id": src.id, "name": src.name, "source": src.source()}))
}

fn os_pc_unpair(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_unpair")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_unpair")?;
    Ok(pc_unpair(api, arg(a, "id")?)?)
}

/// The body of `os_pc_unpair` (and `os_armory_pc_unpair`).
pub fn pc_unpair(api: &ShellApi, id: String) -> Result<Value, String> {
    api.core.armory.pc_unpair(&id).map_err(|e| e.to_string())?;
    Ok(json!({"ok": true}))
}

// ---- OS-GAP-NET-1: the origins each app may reach ---------------------------------------------------------------------------

fn os_net_grants(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_net_grants")?;
    let paths = &api.core.paths;
    let list: Vec<Value> = api
        .core
        .net_grants
        .all()
        .into_iter()
        .map(|(id, origins)| {
            let name = super::manifest::permissions_and_name(paths, &id).map(|(_, n)| n).unwrap_or_else(|_| id.clone());
            json!({"id": id, "name": name, "origins": origins})
        })
        .collect();
    Ok(Value::Array(list))
}

fn os_net_grant_revoke(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_net_grant_revoke")?;
    let (id, origin): (String, String) = (arg(a, "id")?, arg(a, "origin")?);
    app_label(&id)?;
    let removed = api.core.net_grants.revoke(&id, &origin).map_err(|e| e.to_string())?;
    Ok(json!(removed))
}

// ---- OS-BIN-1: the BattalionOS Path --------------------------------------------------------------------------------------------

fn path_view(paths: &Paths) -> Value {
    let mut v = serde_json::to_value(crate::tools::view(paths)).unwrap_or(Value::Null);
    v["userPath"] = crate::userpath::system().map(|s| Value::String(s.describe())).unwrap_or(Value::Null);
    v
}

fn os_path_get(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_path_get")?;
    Ok(path_view(&api.core.paths))
}

fn os_path_set_folders(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_path_set_folders")?;
    authorize_os(&ctx.label, &ctx.principal, "os_path_set_folders")?;
    let folders: Vec<String> = arg(a, "folders")?;
    let paths = &api.core.paths;
    Ok(crate::tools::set_folders(paths, &folders).map(|_| path_view(paths)).map_err(|e| e.to_string())?)
}

fn os_path_outside_terminals(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_path_outside_terminals")?;
    let on: bool = arg(a, "on")?;
    let paths = &api.core.paths;
    let store = crate::userpath::system().ok_or_else(|| "this device has no user PATH to change".to_string())?;
    Ok(crate::userpath::set_outside_terminals(paths, store.as_ref(), on).map(|_| path_view(paths)).map_err(|e| e.to_string())?)
}

// ---- COLL-SYNC-7: Settings > Sync (`os_sync_*`) --------------------------------------------------------------------------------
// Generic over every collection. MOD-SYNC-1: every sync step goes over the OS bus to the `sync.` module, never to the engine's
// functions; the PC's consent switches stay `PcRepo`'s. UR-FIX-3: every call is for the caller (`sync_bus_for`), and what is read
// beside the bus (sync settings, the activity log, migrations, field labels) is read from their home; the pairings and the PC's
// share switch and consents are the machine's (`pc_repo`, owner-managed).

/// A `sync.*` refusal as the shell's error text: the message alone (a `pc` refusal carries the transport error as before).
fn text(e: crate::caps::CapError) -> String {
    e.message
}

/// field key -> label, from the collection's `collection.json` (`fields` as a list of `{key|name, label}` or a map key -> `{label}`).
fn labels(paths: &Paths, slug: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(fs) = crate::fs::open_for(paths) else { return out };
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
fn os_sync_status(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_status")?;
    let (paths, armory, pc, bus) = (user_paths(api, ctx), &api.core.armory, &api.core.pc_repo, api.core.sync_bus_for(&ctx.principal.uid));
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
    Ok(json!({"enabled": sync_on, "connections": connections, "log": log, "phone": phone, "pc": {"share": pc.share().collections, "consents": consents}, "migrations": migrations, "migrationPicks": migration_picks}))
}

/// The PC's "Sync app data with my phone" switch.
fn os_sync_set_share(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_set_share")?;
    let on: bool = arg(a, "on")?;
    Ok(api.core.pc_repo.set_collections(on).map(|_| json!({"on": on})).map_err(|e| e.to_string())?)
}

/// One collection with one device on or off. `side` is `"phone"` (this device's link to PC `device`) or `"pc"` (a paired phone).
fn os_sync_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_set")?;
    let (side, device, slug, on, app_id): (String, String, String, bool, Option<String>) = (arg(a, "side")?, arg(a, "device")?, arg(a, "slug")?, arg(a, "on")?, arg(a, "appId")?);
    let (pc, bus) = (&api.core.pc_repo, api.core.sync_bus_for(&ctx.principal.uid));
    Ok(match (side.as_str(), on) {
        ("pc", on) => pc.set_collection(&device, &slug, on).map(|s| json!({"state": s})).map_err(|e| e.to_string()),
        (_, true) => bus.call("sync.request_again", json!({"pc": device, "slug": slug, "appId": app_id.unwrap_or_default()})).map_err(text),
        (_, false) => bus.call("sync.turn_off", json!({"pc": device, "slug": slug})).map_err(text),
    }?)
}

/// The phone's answer to the consent sheet "<App> wants your PC's <title>. Sync <title> with <PC>?": Allow asks the PC, Not now is kept.
fn os_sync_consent(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_consent")?;
    let (pc, slug, app_id, allow): (String, String, String, bool) = (arg(a, "pc")?, arg(a, "slug")?, arg(a, "appId")?, arg(a, "allow")?);
    let bus = api.core.sync_bus_for(&ctx.principal.uid);
    Ok(if allow { bus.call("sync.request_again", json!({"pc": pc, "slug": slug, "appId": app_id})).map_err(text) } else { bus.call("sync.not_now", json!({"pc": pc, "slug": slug})).map_err(text) }?)
}

/// The phone's consent sheet entries for an app that just opened: `[{pc, pcName, slug, title, appId, text}]`.
fn os_sync_sheet(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_sheet")?;
    let (app_id, app_name): (String, String) = (arg(a, "appId")?, arg(a, "appName")?);
    let bus = api.core.sync_bus_for(&ctx.principal.uid);
    let registry = api.core.armory.collections().unwrap_or_default();
    let open = bus.call("sync.on_app_open", json!({"registry": registry_arg(&registry), "appId": app_id, "appName": app_name})).unwrap_or_default();
    Ok(json!(open["sheet"].as_array().into_iter().flatten().map(|s| json!({"pc": s["pc"], "pcName": s["pcName"], "slug": s["slug"], "title": s["title"], "appId": s["appId"], "text": s["text"]})).collect::<Vec<_>>()))
}

/// "Sync now": every linked collection, or only `slug`, ignoring the back-off. Answers each round's outcome as text.
fn os_sync_now(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_now")?;
    let slug: Option<String> = arg(a, "slug")?;
    let bus = api.core.sync_bus_for(&ctx.principal.uid);
    Ok(json!(bus.call("sync.now", json!({"slug": slug})).ok().and_then(|v| v.as_array().map(Vec::len)).unwrap_or(0)))
}

/// The records of `slug` that need a pick against `peer`: `[{id, mine, theirs, labels}]`.
fn os_sync_conflicts(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_conflicts")?;
    let (peer, slug): (String, String) = (arg(a, "peer")?, arg(a, "slug")?);
    let (h, bus) = (user_paths(api, ctx), api.core.sync_bus_for(&ctx.principal.uid));
    let open = bus.call("sync.conflicts", json!({"peer": peer, "slug": slug})).map_err(text)?;
    let names = labels(&h, &slug);
    let out: Vec<Value> = open.as_array().into_iter().flatten().map(|c| json!({"id": c["id"], "mine": c["mine"], "theirs": c["theirs"], "labels": names})).collect();
    Ok(json!(out))
}

/// The person's pick for record `id`: `pick` is `this` | `other` | `both` | `fields` (then `fields` maps a field to `this` | `other`).
fn os_sync_resolve(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_resolve")?;
    let (peer, slug, id, pick, fields): (String, String, String, String, Option<BTreeMap<String, String>>) = (arg(a, "peer")?, arg(a, "slug")?, arg(a, "id")?, arg(a, "pick")?, arg(a, "fields")?);
    let bus = api.core.sync_bus_for(&ctx.principal.uid);
    Ok(bus.call("sync.resolve", json!({"peer": peer, "slug": slug, "id": id, "pick": pick, "fields": fields.unwrap_or_default()})).map_err(text)?)
}

/// The deleted records of `slug` with their last version: `[{id, values}]`.
fn os_sync_deleted(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_deleted")?;
    let slug: String = arg(a, "slug")?;
    Ok(api.core.sync_bus_for(&ctx.principal.uid).call("sync.deleted", json!({"slug": slug})).map_err(text)?)
}

/// Restore deleted record `id` of `slug` (a new rev; the next round carries it to the other device).
fn os_sync_restore(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_restore")?;
    let (slug, id): (String, String) = (arg(a, "slug")?, arg(a, "id")?);
    Ok(api.core.sync_bus_for(&ctx.principal.uid).call("sync.restore", json!({"slug": slug, "id": id})).map_err(text)?)
}

#[cfg(test)]
mod catalog_json_tests {
    use super::*;
    use crate::armory::{CatalogEntry, Listing, Offer};

    fn entry(extra: Value, source: &str, local: bool) -> CatalogEntry {
        let mut v = json!({"id": "demo-app", "name": "Demo", "publicKey": "RWQabc", "contract": {"min": 1, "max": 1}, "channels": {"stable": "https://x.example/f.json", "beta": "https://x.example/b.json"}});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        CatalogEntry { app: serde_json::from_value(v).unwrap(), source: source.into(), compatible: true, from_local_repo: local }
    }

    #[test]
    fn the_catalog_command_passes_every_catalog_and_feed_field() {
        // CATALOG-FIELDS-1: what the Armory's detail page and category rows read.
        let full = entry(
            json!({"summary": "One line", "publisher": "Pub", "license": "MPL-2.0", "homepage": "https://x.example", "permissions": ["window", "files.read"],
                   "category": "Productivity", "description": "Longer.", "screenshots": ["data:image/png;base64,AA==", "file:///c:/x.png", "https://x.example/s.png"],
                   "platforms": ["windows-x86_64"], "keywords": ["notes", " Notes ", "markdown"], "docs": "https://x.example/docs"}),
            "https://x.example/catalog.json",
            false,
        );
        let l = Listing { apps: vec![full, entry(json!({"homepage": "javascript:x"}), "local:Mine", true)], ..Default::default() };
        let offers = vec![Offer { version: Some("1.2.0".into()), notes: Some("Faster.".into()), size: Some(2_400_000), tool_only: Some(true), cli: Some(vec![battalion_app_api::catalog::FeedTool { name: "demo-run".into(), kind: "mcp".into() }]), ..Default::default() }, Offer::default()];
        let out = catalog_json(&l, offers.into_iter().map(|o| ((o, None), None)).collect(), 8);
        let a = &out["apps"][0];
        assert_eq!((&a["toolOnly"], &a["cli"]), (&json!(true), &json!([{"name": "demo-run", "kind": "mcp"}])));
        // OS-CATALOG-META-1: search words (reader rules: a repeat left out) and the docs link.
        assert_eq!((&a["keywords"], &a["docs"]), (&json!(["notes", "markdown"]), &json!("https://x.example/docs")));
        assert_eq!(a["category"], "Productivity");
        assert_eq!(a["description"], "Longer.");
        assert_eq!(a["screenshots"], json!(["data:image/png;base64,AA==", "https://x.example/s.png"]), "only what the page may load");
        assert_eq!(a["permissions"], json!(["window", "files.read"]));
        assert_eq!(a["license"], "MPL-2.0");
        assert_eq!(a["homepage"], "https://x.example");
        assert_eq!(a["channels"], json!(["beta", "stable"]), "names only, never the feed urls");
        assert_eq!(a["platforms"], json!(["windows-x86_64"]));
        assert_eq!((a["version"].as_str(), a["notes"].as_str(), a["size"].as_u64()), (Some("1.2.0"), Some("Faster."), Some(2_400_000)));
        assert_eq!((a["summary"].as_str(), a["publisher"].as_str()), (Some("One line"), Some("Pub")));
        // An old entry (none of the new fields) and a local repo's: nulls and empties, never an error.
        let b = &out["apps"][1];
        assert!(b["toolOnly"].is_null() && b["cli"].is_null(), "a feed that does not say");
        assert_eq!((&b["keywords"], &b["docs"]), (&json!([]), &Value::Null), "a catalog entry that does not say");
        assert!(b["category"].is_null() && b["description"].is_null() && b["notes"].is_null() && b["size"].is_null());
        assert_eq!(b["screenshots"], json!([]));
        assert!(b["homepage"].is_null(), "not https");
        assert!(b["channels"].is_null(), "a local repo has no channel to pick");
    }
}
