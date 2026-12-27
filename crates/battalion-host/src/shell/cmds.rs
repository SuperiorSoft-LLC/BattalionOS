// SPDX-License-Identifier: MPL-2.0
//! WEB-1: the bodies of the window-independent `os_*` commands, moved from `battalion-desktop/src/commands.rs` and
//! `sync_cmds.rs` with no change of behaviour: the same checks, the same answers, the same error texts. Each body checks its caller
//! first ([`super::access`]), reading the principal and label from the [`ShellCtx`] (the desktop fills them from the session and the
//! calling webview, as the Tauri commands did). Blocking work runs inline: the caller runs the whole call off its UI thread.
//!
//! A body is named after its command, so the source guards that read a command's checks as text find them here.

use super::access::{app_label, authorize_app_read, authorize_frame, authorize_os, authorize_self, authorize_shell};
use super::frame_fs::mine;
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
    ("os_platform", os_platform),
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
    ("os_modules", os_modules),
    ("os_telemetry_get", os_telemetry_get),
    ("os_telemetry_range", os_telemetry_range),
    ("os_telemetry_set", os_telemetry_set),
    ("os_telemetry_clear", os_telemetry_clear),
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
    ("os_peer_pair_start", os_peer_pair_start),
    ("os_peer_pair_cancel", os_peer_pair_cancel),
    ("os_peer_add", os_peer_add),
    ("os_peer_list", os_peer_list),
    ("os_peer_set", os_peer_set),
    ("os_peer_remove", os_peer_remove),
    ("os_peer_open", os_peer_open),
    ("os_peer_setup", os_peer_setup),
    ("os_peer_update", os_peer_update),
    ("os_server_setup", os_server_setup),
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
    // WEB-1B: the commands that need no window but reached the desktop's AppHandle (their emits are shell events now, their
    // window effects ShellHooks).
    ("os_list_apps", os_list_apps),
    ("os_start_app", os_start_app),
    ("os_stop_app", os_stop_app),
    ("os_install_app", os_install_app),
    ("os_update_app", os_update_app),
    ("os_update_app_local", os_update_app_local),
    ("os_switch_app_source", os_switch_app_source),
    ("os_app_back_to_release", os_app_back_to_release),
    ("os_set_app_channel", os_set_app_channel),
    ("os_update_later", os_update_later),
    // UNIFY-7: BattalionOS's own update, one state machine (`crate::osupdate`) behind the host's updater.
    ("os_update_state", os_update_state),
    ("os_update_check", os_update_check),
    ("os_update_set_channel", os_update_set_channel),
    ("os_update_install", os_update_install),
    ("os_update_abort", os_update_abort),
    // UNIFY-WEB-1: the desktop serves the browser version of itself (the host's part: `ShellHooks::browser_access`).
    ("os_fs_private_get", os_fs_private_get),
    ("os_fs_private_add", os_fs_private_add),
    ("os_fs_private_remove", os_fs_private_remove),
    ("os_browser_access_get", os_browser_access_get),
    ("os_browser_access_set", os_browser_access_set),
    ("os_rollback_app", os_rollback_app),
    ("os_remove_app", os_remove_app),
    ("os_armory_repair", os_armory_repair),
    ("os_pc_auto_update", os_pc_auto_update),
    ("os_frame_armory", os_frame_armory),
    ("os_first_run_retry", os_first_run_retry),
    ("os_badge", os_badge),
    ("os_frame_badge", os_frame_badge),
    ("os_keystore_create", os_keystore_create),
    ("os_keystore_unlock", os_keystore_unlock),
    ("os_keystore_lock", os_keystore_lock),
    ("os_keystore_settings", os_keystore_settings),
    ("os_signing_keys", os_signing_keys),
    ("os_signing_key_make", os_signing_key_make),
    ("os_signing_key_add", os_signing_key_add),
    ("os_signing_key_backup", os_signing_key_backup),
    ("os_signing_key_remove", os_signing_key_remove),
    ("os_signing_requests", os_signing_requests),
    ("os_signing_answer", os_signing_answer),
    ("os_frame_fs", os_frame_fs),
    ("os_frame_fs_close", os_frame_fs_close),
    ("os_frame_open_with", os_frame_open_with),
    ("os_open_with_pick", os_open_with_pick),
    ("os_frame_open_file_take", os_frame_open_file_take),
    ("os_frame_notify", os_frame_notify),
    ("os_frame_phone_call", os_frame_phone_call),
    ("os_net_origin_answer", os_net_origin_answer),
    ("os_ask_list", os_ask_list),
    ("os_ask_reply", os_ask_reply),
    ("os_action_answer", os_action_answer),
    ("os_action_rules", os_action_rules),
    ("os_action_rule_remove", os_action_rule_remove),
    ("os_frame_action_done", os_frame_action_done),
    ("os_personal_answer", os_personal_answer),
    ("os_pc_collection_answer", os_pc_collection_answer),
    // UNIFY-4: were DESKTOP_ONLY. The decision (who may, which user, what to answer) is the shell's; the one native step (the
    // sign-in screen, a picker, the default browser) is a ShellHooks method (`docs/unify.md` 2.1 #2, #9-12, #16-20).
    ("os_window_info", os_window_info),
    ("os_lock", os_lock),
    ("os_login_users", os_login_users),
    ("os_login_submit", os_login_submit),
    ("os_login_guest", os_login_guest),
    ("os_frame_pick_file", os_frame_pick_file),
    ("os_frame_pick_folder", os_frame_pick_folder),
    ("os_install_from_folder", os_install_from_folder),
    ("os_local_repo_link", os_local_repo_link),
    ("os_frame_open_external", os_frame_open_external),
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
    let s = api.sup_of(ctx.principal.uid.as_str())?.status(&id).map_err(|e| e.to_string())?;
    Ok(status_json(&s))
}

fn os_app_health(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_app_read(&ctx.label, &id)?;
    let h = api.sup_of(ctx.principal.uid.as_str())?.health(&id).map_err(|e| e.to_string())?;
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

fn os_fs_info(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_fs_info")?;
    let paths = user_paths(api, ctx);
    let err = |e: crate::fs::FsError| format!("{e} [{}]", e.code());
    let fs = crate::fs::open_for(&paths).map_err(err)?;
    let mut out = json!({"root": crate::fs::display(fs.root())});
    // LOCALREPO-PHONE-1: with `path`, one page of that folder of the caller's own Files (the shell's in-app picker on a host
    // with no folder dialog of its own: a phone). The Files rules check it (a path out of the root is refused).
    let (path, cursor): (Option<String>, Option<String>) = (arg(a, "path")?, arg(a, "cursor")?);
    if let Some(path) = path {
        let page = fs.list(&path, cursor.as_deref(), None).map_err(err)?;
        out["entries"] = page.get("entries").cloned().unwrap_or_else(|| json!([]));
        out["cursor"] = page.get("cursor").cloned().unwrap_or(Value::Null);
    }
    Ok(out)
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

/// UNIFY-2: the host's kind for every client (split from the desktop's `os_window_info`, which keeps the calling window's label):
/// `{platform, features, dev, groupWindows}`. Any known window may ask (the login window too, while the session is locked).
fn os_platform(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    super::access::caller_of(&ctx.label)?;
    Ok(super::platform::platform_json(api.hooks().host_kind(), &api.core.paths))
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
        "alwaysSignIn": always_signs_in(api),
    }))
}

/// BUG-HUNT-2: is this a server, which people reach over the network: its sign-in stays on, and nobody is a guest there.
fn always_signs_in(api: &ShellApi) -> bool {
    matches!(api.hooks().host_kind(), super::platform::HostKind::Server)
}

fn os_login_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_login_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_login_set")?;
    let enabled: bool = arg(a, "enabled")?;
    // BUG-HUNT-2: a server without a sign-in does not start on a public address, and on a loopback one it makes every visitor the owner.
    if !enabled && always_signs_in(api) {
        return Err("This server always asks for a sign-in: without it, anyone who opens its address could use it as its owner.".into());
    }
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
    // LOCK-PERSON-1: what still ran for them, and their windows, go with them.
    if let Ok(uid) = crate::UserId::new(&id) {
        api.core.sups.for_user(&uid).stop_all();
    }
    api.person_gone(&id);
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
    // Q2 (`docs/unify.md` 3.1): no guest sign-in on a phone (one person's device); the setting does not apply there.
    if api.hooks().host_kind() == super::HostKind::Mobile {
        return Err(ShellError::new("guest_off_on_mobile", "guest sign-in does not apply on a phone"));
    }
    let on = crate::usermgmt::set_guest(&api.core.paths, enabled)?;
    Ok(json!({ "guestEnabled": on }))
}

fn os_keystore_status(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_keystore_status")?;
    let vault = api.core.vault.for_user(&ctx.principal.uid);
    Ok(json!(vault.status()))
}

// ---- UNIFY-4: the window's identity, the lock and the sign-in screen (were DESKTOP_ONLY) ----------------------------------------

/// The calling window: `{label, app}` (`app`: the app a window of an app speaks for, else null). The label is the caller's own
/// (the desktop's from the calling webview, a server's connection is `main`), never from the arguments. The host's kind and
/// features are `os_platform` (UNIFY-2).
fn os_window_info(_api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    let app = match super::access::caller_of(&ctx.label)? {
        super::access::Caller::App(id) => Value::String(id),
        _ => Value::Null,
    };
    Ok(json!({"label": ctx.label, "app": app}))
}

/// UR-7: lock the session now (the shell). Refused with login off (nothing but `auto` could unlock it). The host's sign-in screen
/// covers the shell ([`ShellHooks::show_login`](super::ShellHooks::show_login)) and the shell's commands wait for a sign-in; apps
/// keep running. Over the network a session is a browser's own: its gateway locks it (WEB-3, `POST /v1/lock`), never this
/// host's one session.
fn os_lock(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_lock")?;
    if ctx.transport != crate::Transport::Local {
        return Err(ShellError::new("not_available", "a browser session is locked by its own gateway (POST /v1/lock), never this host's session"));
    }
    api.lock_session()?;
    Ok(Value::Null)
}

/// UNIFY-4: a sign-in screen call (`os_login_users`, `os_login_submit`, `os_login_guest`): the host's own sign-in window only,
/// on this device. Over the network a person signs in at `POST /v1/login` (WEB-3): the user list is never sent there, and guest
/// and automatic sign-in are refused.
/// `caller`: the calling window (`caller_of(&ctx.label)`, read in each body).
fn sign_in_screen(ctx: &ShellCtx, caller: super::access::Caller, cmd: &str) -> Result<(), ShellError> {
    if ctx.transport != crate::Transport::Local {
        return Err(ShellError::new("not_available", format!("{cmd} is for this device's own sign-in screen; over the network sign in with POST /v1/login")));
    }
    match caller {
        super::access::Caller::Login => Ok(()),
        _ => Err(ShellError::new("denied", format!("{cmd} is for the login window only"))),
    }
}

/// Q2 (`docs/unify.md` 3.1): no guest sign-in on a phone (one person's device): the setting does not apply there.
fn guest_allowed(api: &ShellApi, users: &crate::userreg::Users) -> bool {
    users.login.guest_enabled && api.hooks().host_kind() != super::HostKind::Mobile
}

/// UR-7: the people the login window offers: `{enabled, locked, current, users: [{id, name, methods}], guestEnabled}`. Guests
/// only when guest sign-in is on (never on a phone). Never a secret. The login window only.
fn os_login_users(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    sign_in_screen(ctx, super::access::caller_of(&ctx.label)?, "os_login_users")?;
    let c = &api.core;
    let users = crate::userreg::load_users(&c.paths.system()).map_err(|e| e.to_string())?;
    let guest = guest_allowed(api, &users);
    let list: Vec<Value> = users
        .users
        .iter()
        .filter(|u| guest || u.role != crate::userreg::GUEST_ROLE)
        .filter_map(|u| {
            let uid = crate::UserId::new(&u.id).ok()?;
            Some(json!({ "id": u.id, "name": u.name, "methods": crate::auth::methods(&c.paths, &c.auth, &users, &uid) }))
        })
        .collect();
    Ok(json!({
        "enabled": users.login.enabled,
        "locked": c.login.lock().unwrap_or_else(|p| p.into_inner()).locked(),
        "current": c.principal().uid.as_str(),
        "users": list,
        "guestEnabled": guest,
    }))
}

/// UR-7: a sign-in from the login window: `user` and their `password`. On success the session is unlocked and switched to that
/// person when it is another one (the previous user's apps keep running unless `login.stopAppsOnSwitch`), the shell hears
/// `os://login-changed` `{user, locked: false}` and the sign-in screen closes. A failure says only that it did not match.
fn os_login_submit(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    use crate::auth::{Credential, Providers, PASSWORD};
    sign_in_screen(ctx, super::access::caller_of(&ctx.label)?, "os_login_submit")?;
    let user: String = arg(a, "user")?;
    let password = Credential::secret(take_string(a, "password")?);
    let uid = crate::UserId::new(&user).map_err(|_| ShellError::from("unknown user"))?;
    let who = crate::auth::sign_in(&api.core.paths, &Providers::shipped(), &uid, PASSWORD, &password, ctx.transport).map_err(|e| match e {
        crate::auth::AuthError::Wrong => "the password did not match".to_string(),
        e => e.to_string(),
    })?;
    Ok(api.finish_sign_in(who))
}

/// UR-FIX-1: the Guest button of the login window. Signs a guest in with no password: only while `login.guestEnabled` is on, only
/// on this device (the same rule as `auto`), never on a phone (Q2). Uses the one guest record (made on first use); the guest's
/// data is wiped when someone else signs in over them (UR-8A). The login window only.
fn os_login_guest(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    sign_in_screen(ctx, super::access::caller_of(&ctx.label)?, "os_login_guest")?;
    let paths = &api.core.paths;
    let users = crate::userreg::load_users(&paths.system()).map_err(|e| e.to_string())?;
    if !guest_allowed(api, &users) {
        return Err(crate::principal::SignInError::GuestOff.to_string().into());
    }
    let id = crate::usermgmt::ensure_guest(paths, now_ms())?;
    let uid = crate::UserId::new(&id).map_err(|e| e.to_string())?;
    let who = crate::auth::sign_in_guest(paths, &uid, ctx.transport).map_err(|e| e.to_string())?;
    Ok(api.finish_sign_in(who))
}

impl ShellApi {
    /// UR-7: lock the host's session (the shell's Lock, the tray's, an OS lock with `login.lockOnOsLock`). Refused with login off.
    /// The shell hears `os://login-changed` `{locked: true}` and the host's sign-in screen covers it; when the host has none the
    /// lock is taken back (a lock nobody could open is never left behind).
    pub fn lock_session(&self) -> Result<(), String> {
        let c = &self.core;
        let users = crate::userreg::load_users(&c.paths.system()).map_err(|e| e.to_string())?;
        // REVIEW-NEXT-1 A3: only a lock this call made is taken back. One that was there (the start, with sign-in on) ends by a sign-in.
        let was_locked = {
            let mut l = c.login.lock().unwrap_or_else(|p| p.into_inner());
            let was = l.locked();
            l.lock(&users).map_err(|e| e.to_string())?;
            was
        };
        super::access::set_shell_locked(true);
        if let Err(e) = self.hooks().show_login(true) {
            if !was_locked {
                *c.login.lock().unwrap_or_else(|p| p.into_inner()) = crate::auth::SessionLock::new();
                super::access::set_shell_locked(false);
            }
            return Err(e);
        }
        self.emit_user(&self.signed_in_uid(), super::events::LOGIN_CHANGED, json!({ "locked": true }));
        Ok(())
    }

    /// The common end of a sign-in on this device's screen: switch the session to `who`, wipe a guest left behind, unlock, tell
    /// the shell and close the screen. Answers `{user}`.
    fn finish_sign_in(&self, who: crate::Principal) -> Value {
        use crate::principal::OnSwitch;
        let c = &self.core;
        let uid = who.uid.clone();
        let stop_apps = crate::userreg::load_users(&c.paths.system()).map(|u| u.login.stop_apps_on_switch).unwrap_or(false);
        let on_switch = self.switch_host_session(who, stop_apps);
        let switched = matches!(on_switch, OnSwitch::Stop(_) | OnSwitch::KeepRunning(_));
        if let OnSwitch::Stop(prev) | OnSwitch::KeepRunning(prev) = &on_switch {
            // UR-FIX-4: the previous user's vault is locked before the next user gets control; signing back in unlocks again.
            c.vault.lock_user(prev);
            // SESSION-END-2: and the paired computers' desktops they opened in this screen's window end, here and there.
            c.peer_links.tunnel_tokens.forget_window(prev.as_str());
            // LOCK-PERSON-1: what a start from outside asked the person before to open is not opened for the next one.
            *c.open_request.lock().unwrap_or_else(|p| p.into_inner()) = None;
            self.end_openings(|o| o.session.is_none() && o.uid == prev.as_str());
            // UR-8A: a guest signing out loses their data: their apps stop, then `users/<guest>/` is wiped (their rows only).
            if crate::usermgmt::is_guest(&c.paths, prev.as_str()) {
                c.sups.for_user(prev).stop_all();
                self.person_gone(prev.as_str());
                let _ = crate::usermgmt::wipe_if_guest(&c.paths, prev.as_str());
                crate::oslog::line("login: guest signed out, their data wiped");
            }
        }
        if let OnSwitch::Stop(prev) = &on_switch {
            c.sups.for_user(prev).stop_all();
        }
        // The sign-in unlocks: whoever signed in is now the session's person.
        *c.login.lock().unwrap_or_else(|p| p.into_inner()) = crate::auth::SessionLock::new();
        super::access::set_shell_locked(false);
        // UR-FIX-2: the lock indicator is the vault of who signed in. Each person's windows are on their own desk (LOCK-PERSON-1).
        self.keystore_changed(&uid);
        crate::oslog::line(format!("login: '{}' signed in", uid.as_str()));
        self.emit_user(uid.as_str(), super::events::LOGIN_CHANGED, json!({ "user": uid.as_str(), "locked": false, "switched": switched }));
        self.hooks().login_done();
        json!({ "user": uid.as_str() })
    }
}

// ---- automatic updates -------------------------------------------------------------------------------------------------------

fn auto_update_json(a: &crate::armory::Armory) -> Value {
    let u = a.auto_update();
    json!({"os": u.os, "apps": u.apps, "quietStart": u.quiet_start, "quietEnd": u.quiet_end, "idleOnly": u.idle_only, "realHome": crate::armory::autoupdate::is_real_home(a.paths())})
}

/// MOD-HEADLESS-1: the module host from the shell, so a headless server (and any client) can drive a live module swap:
/// `{cmd: "modules.status" | "modules.swap" | "modules.rollback" | "modules.grants" | "modules.grant" | "modules.revoke" | "modules.sync", args}`. `modules.sync` runs the module feeds now
/// (`armory.moduleFeeds`) and answers what each feed did. Needs the update right (the owner holds it).
fn os_modules(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_modules")?;
    authorize_os(&ctx.label, &ctx.principal, "os_modules")?;
    let cmd: String = arg(a, "cmd")?;
    let args = a.get_mut("args").map(Value::take).unwrap_or_else(|| json!({}));
    match cmd.as_str() {
        "modules.sync" => api.core.sync_modules_now("command").ok_or_else(|| "the module feeds could not be synced [refused]".to_string()).map_err(Into::into),
        "modules.status" | "modules.swap" | "modules.rollback" | "modules.grants" | "modules.grant" | "modules.revoke" => Ok(api.core.modules(&cmd, args)?),
        other => Err(format!("'{other}' is not a module command of the shell [bad_args]").into()),
    }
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
    let on: Option<bool> = arg(a, "on")?;
    if on.is_some() && !ctx.principal.holds("os.trust") {
        return Err(ShellError::new("denied", "Your account may not do that on this computer. Ask its owner. [denied]"));
    }
    Ok(developer_installs(api, on)?)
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

// ---- PAIR-1: computers paired with this one (docs/pairing.md) ----------------------------------------------------------------
// Shell-only, right `os.peers.manage`. A person sees and changes only the pairings they made. No answer carries a secret.

fn peer_err(e: crate::peers::PeerError) -> ShellError {
    e.to_string().into()
}

fn os_peer_pair_start(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_pair_start")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_pair_start")?;
    let url: Option<String> = arg(a, "url")?;
    let peers = &api.core.peers;
    // The address the other computer dials: the caller's (Browser access knows it), else the setting, else none (code only).
    let url = url.filter(|u| !u.trim().is_empty()).or_else(|| Some(peers.settings().public_url.clone()).filter(|u| !u.trim().is_empty()));
    let url = url.map(|u| crate::peers::check_url(&u)).transpose().map_err(peer_err)?;
    let (code, expires_at) = peers.start_pair(ctx.principal.uid.as_str(), now_ms());
    let link = url.as_deref().map(|u| crate::peers::make_link(u, &code, &api.core.peers.own_name()));
    Ok(json!({"code": code, "expiresAt": expires_at, "url": url, "link": link, "name": peers.own_name()}))
}

fn os_peer_pair_cancel(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_pair_cancel")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_pair_cancel")?;
    api.core.peers.cancel_pair();
    Ok(json!({"ok": true}))
}

fn os_peer_add(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_add")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_add")?;
    let (link, url, code, allow_write): (Option<String>, Option<String>, Option<String>, Option<bool>) = (arg(a, "link")?, arg(a, "url")?, arg(a, "code")?, arg(a, "allowWrite")?);
    let link = match (link, url, code) {
        (Some(l), _, _) => crate::peers::parse_link(&l).map_err(peer_err)?,
        (None, Some(u), Some(c)) if !c.trim().is_empty() => crate::peers::Link { url: crate::peers::check_url(&u).map_err(peer_err)?, code: c.trim().to_string() },
        _ => return Err("give the pairing link, or the computer's address and code [bad_args]".into()),
    };
    let vault = api.core.vault.for_user(&ctx.principal.uid);
    let view = api.core.peers.pair_with(&vault, ctx.principal.uid.as_str(), &link, allow_write.unwrap_or(true)).map_err(peer_err)?;
    // PAIR-2: dial it now, not on the next round.
    api.dial_peers();
    Ok(json!(view))
}

fn os_peer_list(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_list")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_list")?;
    let peers = &api.core.peers;
    let server = peers.is_server();
    let caps: Vec<Value> = crate::peers::CAPABILITIES.iter().map(|c| json!({"id": c.id, "available": c.available, "onWhenMissing": crate::peers::grant_of(server, &BTreeMap::new(), c).on})).collect();
    // PAIR-2: each pairing's link status (online, offline, connecting, locked, unpaired), from the link table in memory.
    let links = &api.core.peer_links;
    let tunnel_ready = links.gateway().is_some();
    let list: Vec<Value> = peers
        .list(ctx.principal.uid.as_str())
        .into_iter()
        .map(|p| {
            let status = links.status(&p.id);
            // SWITCH-1: whether its desktop can be opened from here directly (this side dials it, so its address is known).
            let direct = p.side == crate::peers::Side::Dialer && p.url.is_some();
            // SWITCH-2: one that dials this computer opens through the link, served by this computer's own gateway.
            let tunnel = !direct && tunnel_ready;
            let mut v = json!(p);
            // SEC-LAND-1: each capability as it counts here, so a page never guesses what a missing row means.
            v["grants"] = json!(crate::peers::grants_now(server, &p.grants));
            v["status"] = json!(status);
            v["direct"] = json!(direct);
            v["tunnel"] = json!(tunnel);
            v
        })
        .collect();
    Ok(json!({"peers": list, "pairingUntil": peers.pair_live_until(now_ms()), "capabilities": caps, "name": peers.own_name()}))
}

fn os_peer_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_set")?;
    let (id, name, grants): (String, Option<String>, Option<BTreeMap<String, crate::peers::Grant>>) = (arg(a, "id")?, arg(a, "name")?, arg(a, "grants")?);
    let view = api.core.peers.set(ctx.principal.uid.as_str(), &id, name.as_deref(), grants.as_ref()).map_err(peer_err)?;
    // PAIR-3: the other computer hears the new grant at once (its peer root's `writable`); the check stays here.
    if grants.is_some() {
        api.core.peer_links.send_hello(&id, &api.core.peers.own_name(), crate::peerlink::grants_write(api, &id));
    }
    // PAIR-QA: a new name shows in an open Files at once (its sidebar reads the roots again on the event).
    if name.is_some() {
        api.core.peer_links.tell_roots(&id);
    }
    Ok(json!(view))
}

fn os_peer_remove(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_remove")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_remove")?;
    let id: String = arg(a, "id")?;
    let vault = api.core.vault.for_user(&ctx.principal.uid);
    let (removed, secret_removed) = api.core.peers.remove(&vault, ctx.principal.uid.as_str(), &id).map_err(peer_err)?;
    if removed {
        // PAIR-2: the link says bye and closes now; the dialer stops and forgets the secret it held in memory.
        api.core.peer_links.unpair(&id);
        api.core.peer_updates.near.forget(&id);
        // PAIR-QA: and it leaves an open Files at once.
        api.tell_root_removed(ctx.principal.uid.as_str(), &id);
    }
    Ok(json!({"removed": removed, "secretRemoved": secret_removed}))
}

/// SWITCH-1: open a paired computer's own desktop. Asks the other computer, over the link, for a one-time sign-in ticket for the
/// person who paired there (its `desktop` grant decides), and answers the address to open: `<its url>/?ticket=<ticket>` for a
/// computer this side dials. SWITCH-2: a computer that dials this one (no address for it here, e.g. behind NAT) is opened through
/// the link: the address is this computer's own gateway, on the pairing's tunnel origin (`crate::peertunnel`).
fn os_peer_open(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_open")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_open")?;
    api.peer_open(ctx, a, None, None, Some(crate::peers::app_origin().into()))
}

impl ShellApi {
    /// `os_peer_open` (module text above). `site`: where the caller's page reached this computer's gateway (the gateway answers the
    /// command for a browser), or why a tunnel origin cannot be served there (`"text [code]"`); `None`: the desktop's own window, whose tunnel origin is on this computer's running gateway at
    /// `localhost`. `session`: the hash of the calling browser session (the tunnel sign-in ends with it). `page`: the origin of the
    /// page that will show the desktop, as this computer knows it (never asked of the page).
    pub fn peer_open(&self, ctx: &ShellCtx, a: &mut Value, site: Option<Result<crate::peertunnel::Site, String>>, session: Option<String>, page: Option<String>) -> R {
        let api = self;
        authorize_shell(&ctx.label, "os_peer_open")?;
        authorize_os(&ctx.label, &ctx.principal, "os_peer_open")?;
        let id: String = arg(a, "id")?;
        let uid = ctx.principal.uid.as_str();
        let peer = api.core.peers.list(uid).into_iter().find(|p| p.id == id).ok_or("no such paired computer [not_found]")?;
        let direct = match (peer.side, peer.url.as_deref()) {
            (crate::peers::Side::Dialer, Some(u)) => Some(u.to_string()),
            _ => None,
        };
        // SWITCH-2: the tunnel's origin is known before anything is asked of the other computer.
        let tunnel = match &direct {
            Some(_) => None,
            None => Some(match site {
                Some(Ok(s)) => s,
                Some(Err(why)) => return Err(why.into()),
                None => {
                    let gw = api.core.peer_links.gateway().ok_or_else(|| format!("{} can only be opened through the link while this computer's Browser access is on [not_reachable]", peer.name))?;
                    crate::peertunnel::Site { scheme: "http".into(), base: "localhost".into(), port: format!(":{}", gw.addr.port()) }
                }
            }),
        };
        // PAIR-FIX-1: its desktop and its app pages let this window frame them, and no other: it is told which window, over the link.
        // TUNNEL-APPS-1: also when it is opened through the link (the desktop app's window is not on the tunnel host's site).
        let ask = match page.as_deref().and_then(crate::peers::page_origin) {
            Some(page) => json!({"page": page}),
            _ => json!({}),
        };
        let v = api.core.peer_links.call(&id, crate::peers::DESKTOP_TICKET, ask).map_err(|e| ShellError::from(e.to_string()))?;
        let ticket = v.get("ticket").and_then(Value::as_str).filter(|t| !t.is_empty()).ok_or("the other computer answered without a sign-in ticket [failed]")?;
        // SESSION-END-2: remembered, so a sign-out here ends it there.
        let at = now_ms();
        let opening = crate::peeropenings::Opening { id: crate::peers::opening_id(ticket), peer: id.clone(), uid: uid.to_string(), session: session.clone(), at, over: false };
        api.core.peers.openings.add(opening, api.core.peer_links.settings().opening_keep_ms);
        // PAIR-FIX-1: an older computer does not say whether its desktop came up.
        let tells = v.get("tellsState").and_then(Value::as_bool) == Some(true);
        let Some(site) = tunnel else {
            let mut open = url::Url::parse(&format!("{}/", direct.unwrap_or_default())).map_err(|_| "the paired computer's address is not usable [failed]")?;
            open.query_pairs_mut().append_pair("ticket", ticket);
            return Ok(json!({"url": open.as_str(), "name": peer.name, "expiresAt": v.get("expiresAt"), "tellsState": tells}));
        };
        // An older computer says nothing about its gateway; one that says it has none cannot serve its desktop.
        if v.get("gateway").and_then(Value::as_bool) == Some(false) {
            return Err(format!("{} does not serve its desktop: turn on Browser access on {} [not_available]", peer.name, peer.name).into());
        }
        let entry = crate::peertunnel::Entry { uid: uid.to_string(), session, peer: id.clone() };
        let (enter, expires) = api.core.peer_links.tunnel_tokens.mint_enter(entry, api.core.peer_links.settings(), now_ms());
        let origin = crate::peertunnel::origin(&site.scheme, &id, &site.base, &site.port);
        let mut open = url::Url::parse(&format!("{origin}{}", crate::peertunnel::ENTER_PATH)).map_err(|_| "this computer's tunnel address is not usable [failed]")?;
        open.query_pairs_mut().append_pair("t", &enter).append_pair("ticket", ticket);
        let expires_at = v.get("expiresAt").and_then(Value::as_u64).map_or(expires, |far| far.min(expires));
        Ok(json!({"url": open.as_str(), "name": peer.name, "expiresAt": expires_at, "tunnel": true, "origin": origin, "tellsState": tells}))
    }
}

/// SERVER-SETUP-1: one step of getting a paired computer ready for a job (docs/pairing.md section 13), asked of it over the link
/// (its `setup` grant decides; `crate::peersetup` serves it there). `step`: `check` (`apps`, `ports`), `install` (`app`), `grant`
/// (`capability`, `write`), or `call` (`cmd`, `args`: one call of a capability an app serves there, e.g. to ask that app whether it
/// can work). The page asks the person before `install` and `grant`; the OS names no job.
fn os_peer_setup(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_peer_setup")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_setup")?;
    let (id, step): (String, String) = (arg(a, "id")?, arg(a, "step")?);
    let uid = ctx.principal.uid.as_str();
    api.core.peers.list(uid).into_iter().find(|p| p.id == id).ok_or("no such paired computer [not_found]")?;
    let pick = |keys: &[&str]| -> Value {
        let mut o = serde_json::Map::new();
        for k in keys {
            if let Some(v) = a.get(*k) {
                o.insert((*k).to_string(), v.clone());
            }
        }
        Value::Object(o)
    };
    let (cmd, args) = match step.as_str() {
        "check" => (crate::peersetup::CHECK.to_string(), pick(&["apps", "ports"])),
        "install" => (crate::peersetup::INSTALL.to_string(), pick(&["app"])),
        "grant" => (crate::peersetup::GRANT.to_string(), pick(&["capability", "write"])),
        "call" => {
            let cmd: String = arg(a, "cmd")?;
            if !crate::peers::capability_of(&cmd).is_some_and(|c| c.by_app) {
                return Err(format!("{cmd} is not a call of a capability an app serves [bad_args]").into());
            }
            let args = a.get("args").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
            (cmd, args)
        }
        other => return Err(format!("unknown setup step '{other}' (check, install, grant, call) [bad_args]").into()),
    };
    api.core.peer_links.call(&id, &cmd, args).map_err(|e| ShellError::from(e.to_string()))
}

/// PEER-UPDATE-1 (docs/pairing.md section 14): update BattalionOS, or install or update an app, on a paired computer from this one's own
/// update sources (its `update` grant decides there). `step`: `state` (`apps`: the app ids to look at, `check`: read the sources now)
/// answers what runs there, what is newer here and the running update; `start` (`app`, or none for BattalionOS) begins one. The page
/// asks the person before `start`.
fn os_peer_update(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    use crate::peerupdate::{near, What};
    authorize_shell(&ctx.label, "os_peer_update")?;
    authorize_os(&ctx.label, &ctx.principal, "os_peer_update")?;
    let (id, step): (String, String) = (arg(a, "id")?, arg(a, "step")?);
    let peer = api.core.peers.list(ctx.principal.uid.as_str()).into_iter().find(|p| p.id == id).ok_or("no such paired computer [not_found]")?;
    match step.as_str() {
        "state" => {
            let (apps, check): (Option<Vec<String>>, Option<bool>) = (arg(a, "apps")?, arg(a, "check")?);
            near::state(api, &peer, &apps.unwrap_or_default(), check.unwrap_or(false))
        }
        "start" => {
            let app: Option<String> = arg(a, "app")?;
            near::start(api, &peer, app.map_or(What::Os, |app| What::App { app }))
        }
        other => return Err(format!("unknown update step '{other}' (state, start) [bad_args]").into()),
    }
    .map_err(|e| ShellError::from(e.to_string()))
}

/// SERVER-KIT-1 (docs/server-install.md, "From your desktop"): set up a new server over SSH and pair with it. The host does it.
fn os_server_setup(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_server_setup")?;
    authorize_os(&ctx.label, &ctx.principal, "os_server_setup")?;
    api.hooks().server_setup(api, ctx, a)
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
    authorize_os(&ctx.label, &ctx.principal, "os_path_outside_terminals")?;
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
    authorize_os(&ctx.label, &ctx.principal, "os_sync_set_share")?;
    let on: bool = arg(a, "on")?;
    Ok(api.core.pc_repo.set_collections(on).map(|_| json!({"on": on})).map_err(|e| e.to_string())?)
}

/// One collection with one device on or off. `side` is `"phone"` (this device's link to PC `device`) or `"pc"` (a paired phone).
fn os_sync_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_sync_set")?;
    let (side, device, slug, on, app_id): (String, String, String, bool, Option<String>) = (arg(a, "side")?, arg(a, "device")?, arg(a, "slug")?, arg(a, "on")?, arg(a, "appId")?);
    if side == "pc" {
        // What a paired phone may sync from this computer is the same choice as the share switch.
        authorize_os(&ctx.label, &ctx.principal, "os_sync_set_share")?;
    }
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

// ---- WEB-1B: the app commands (were on NOT_YET_MOVED: their window effects are hooks, their emits shell events) -------------

fn os_list_apps(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_list_apps")?;
    authorize_os(&ctx.label, &ctx.principal, "os_list_apps")?;
    Ok(api.list_apps(&ctx.principal)?)
}

fn os_start_app(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_shell(&ctx.label, "os_start_app")?;
    authorize_os(&ctx.label, &ctx.principal, "os_start_app")?;
    Ok(status_json(&api.start_app(&ctx.principal, &id)?))
}

fn os_stop_app(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_shell(&ctx.label, "os_stop_app")?;
    authorize_os(&ctx.label, &ctx.principal, "os_stop_app")?;
    Ok(status_json(&api.stop_app(ctx.principal.uid.as_str(), &id)?))
}

fn os_install_app(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, channel, accept): (String, Option<String>, Option<super::apps::Accept>) = (arg(a, "id")?, arg(a, "channel")?, arg(a, "accept")?);
    authorize_shell(&ctx.label, "os_install_app")?;
    authorize_os(&ctx.label, &ctx.principal, "os_install_app")?;
    api.accept_source(Some(&id), accept.as_ref())?;
    Ok(api.install_app(&ctx.principal, id, channel)?)
}

fn os_update_app(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, now, accept): (String, Option<bool>, Option<super::apps::Accept>) = (arg(a, "id")?, arg(a, "now")?, arg(a, "accept")?);
    authorize_shell(&ctx.label, "os_update_app")?;
    authorize_os(&ctx.label, &ctx.principal, "os_update_app")?;
    api.accept_source(Some(&id), accept.as_ref())?;
    Ok(api.update_app(ctx.principal.uid.as_str(), id, now)?)
}

fn os_switch_app_source(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, source, fingerprint): (String, String, String) = (arg(a, "id")?, arg(a, "source")?, arg(a, "fingerprint")?);
    authorize_shell(&ctx.label, "os_switch_app_source")?;
    authorize_os(&ctx.label, &ctx.principal, "os_switch_app_source")?;
    Ok(api.switch_app_source(ctx.principal.uid.as_str(), id, source, fingerprint)?)
}

fn os_update_app_local(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, source, fingerprint): (String, String, Option<String>) = (arg(a, "id")?, arg(a, "source")?, arg(a, "fingerprint")?);
    authorize_shell(&ctx.label, "os_update_app_local")?;
    authorize_os(&ctx.label, &ctx.principal, "os_update_app_local")?;
    Ok(api.update_app_local(ctx.principal.uid.as_str(), id, source, fingerprint)?)
}

fn os_app_back_to_release(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_shell(&ctx.label, "os_app_back_to_release")?;
    authorize_os(&ctx.label, &ctx.principal, "os_app_back_to_release")?;
    Ok(api.app_back_to_release(ctx.principal.uid.as_str(), id)?)
}

fn os_set_app_channel(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, channel): (String, String) = (arg(a, "id")?, arg(a, "channel")?);
    authorize_shell(&ctx.label, "os_set_app_channel")?;
    authorize_os(&ctx.label, &ctx.principal, "os_set_app_channel")?;
    api.set_app_channel(ctx.principal.uid.as_str(), id, channel)?;
    Ok(Value::Null)
}

/// UNIFY-7: an OS update command. Every one is the shell's own and checked against the caller's rights (`authorize_os`, UR-5;
/// the phone checked `authorize_shell` only before), then answered by the host's updater ([`super::ShellHooks::os_update_call`]):
/// the desktop's MSI, the phone's APK, or a server's defined "updates come from the image" answer.
fn os_update_op(api: &ShellApi, cmd: &str, a: &Value) -> R {
    crate::osupdate::Op::parse(cmd, a)?;
    api.hooks().os_update_call(cmd, a).map_err(ShellError::from)
}

fn os_update_state(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_update_state")?;
    authorize_os(&ctx.label, &ctx.principal, "os_update_state")?;
    os_update_op(api, "os_update_state", a)
}

fn os_update_check(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_update_check")?;
    authorize_os(&ctx.label, &ctx.principal, "os_update_check")?;
    os_update_op(api, "os_update_check", a)
}

fn os_update_set_channel(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_update_set_channel")?;
    authorize_os(&ctx.label, &ctx.principal, "os_update_set_channel")?;
    os_update_op(api, "os_update_set_channel", a)
}

fn os_update_install(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_update_install")?;
    authorize_os(&ctx.label, &ctx.principal, "os_update_install")?;
    os_update_op(api, "os_update_install", a)
}

fn os_update_abort(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_update_abort")?;
    authorize_os(&ctx.label, &ctx.principal, "os_update_abort")?;
    os_update_op(api, "os_update_abort", a)
}

/// FS-PRIVATE-1: Settings, "Folders apps can't see": `{root, folders: [{path, there}]}`. `os.settings`.
fn os_fs_private_get(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_fs_private_get")?;
    authorize_os(&ctx.label, &ctx.principal, "os_fs_private_get")?;
    Ok(crate::fsprivate::view(&api.core.paths)?)
}

/// FS-PRIVATE-1: what a browser must not reach, a browser does not open either: on a computer with its own screen the list is
/// changed there. A server has no other screen.
fn private_changed_here(api: &ShellApi, ctx: &ShellCtx) -> Result<(), ShellError> {
    if ctx.transport != crate::Transport::Local && api.hooks().host_kind() != super::HostKind::Server {
        return Err(ShellError::new("denied", "this list is changed at the computer itself, not from a browser"));
    }
    Ok(())
}

/// FS-PRIVATE-1: hide one more folder: `path` (a full path, or one in Files), else the host's folder dialog (cancelled: nothing
/// changes). Answers the list. `os.settings`.
fn os_fs_private_add(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_fs_private_add")?;
    authorize_os(&ctx.label, &ctx.principal, "os_fs_private_add")?;
    private_changed_here(api, ctx)?;
    let given: Option<String> = arg(a, "path")?;
    let path = match given {
        Some(p) => Some(p),
        None => api.hooks().pick(&ctx.label, &super::Pick::Folder { title: "Choose a folder to hide from apps".into() })?,
    };
    let paths = &api.core.paths;
    Ok(match path {
        Some(p) => crate::fsprivate::add(paths, &p)?,
        None => crate::fsprivate::view(paths)?,
    })
}

/// FS-PRIVATE-1: show one folder of the list (`path`, as `os_fs_private_get` gave it) to apps again. Answers the list. `os.settings`.
fn os_fs_private_remove(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_fs_private_remove")?;
    authorize_os(&ctx.label, &ctx.principal, "os_fs_private_remove")?;
    private_changed_here(api, ctx)?;
    let path: String = arg(a, "path")?;
    Ok(crate::fsprivate::remove(&api.core.paths, &path)?)
}

/// UNIFY-WEB-1: Settings > Browser access: on or off, the port, loopback or LAN, and the address to open. `os.settings`.
fn os_browser_access_get(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_browser_access_get")?;
    authorize_os(&ctx.label, &ctx.principal, "os_browser_access_get")?;
    api.hooks().browser_access(api, "get", a)
}

/// UNIFY-WEB-1: change browser access (`enabled`, `port`, `lan`). Only at the screen it serves: a browser may not open the OS
/// wider (to the LAN) or move it, nor turn off the access it is using; that is the person at the desktop's to decide.
fn os_browser_access_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_browser_access_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_browser_access_set")?;
    if ctx.transport != crate::Transport::Local {
        return Err(ShellError::new("denied", "browser access is changed at the desktop itself, never from a browser"));
    }
    api.hooks().browser_access(api, "set", a)
}

fn os_update_later(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_shell(&ctx.label, "os_update_later")?;
    Ok(api.update_later(ctx.principal.uid.as_str(), id)?)
}

fn os_rollback_app(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_shell(&ctx.label, "os_rollback_app")?;
    authorize_os(&ctx.label, &ctx.principal, "os_rollback_app")?;
    Ok(api.rollback_app(ctx.principal.uid.as_str(), id)?)
}

fn os_remove_app(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_shell(&ctx.label, "os_remove_app")?;
    authorize_os(&ctx.label, &ctx.principal, "os_remove_app")?;
    Ok(api.remove_app(&ctx.principal, id)?)
}

/// "Repair Armory" (Start menu, and the shell's notice when no Armory is installed): every app BattalionOS carries in its
/// install folder (`bundled/`) is put back from that copy, whole or not; its data stays.
fn os_armory_repair(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_armory_repair")?;
    authorize_os(&ctx.label, &ctx.principal, "os_armory_repair")?;
    Ok(api.armory_repair(ctx.principal.uid.as_str())?)
}

/// `pcRepo.autoUpdate` on: update each app from a paired PC that has a newer version there. Off (the default): nothing.
fn os_pc_auto_update(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_pc_auto_update")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_auto_update")?;
    Ok(api.pc_auto_update(ctx.principal.uid.as_str())?)
}

/// Run the first-run install again (Retry after a failure or while offline). Returns the outcome as text; progress is the
/// `os://first-run` event. A second call while one runs is refused by the Armory's own app lock, not queued.
fn os_first_run_retry(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_first_run_retry")?;
    let out = api.run_first_run(ctx.principal.uid.as_str());
    Ok(json!({"outcome": format!("{out:?}")}))
}

// ---- badges ---------------------------------------------------------------------------------------------------------------------

/// The app's own badge: a count, a short text, or null / 0 / "" to clear it. The app is the window making the call (its label),
/// never an argument. The badge goes away when the app stops, is updated or is removed.
fn os_badge(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (count, text): (Option<u64>, Option<String>) = (arg(a, "count")?, arg(a, "text")?);
    let id = authorize_self(&ctx.label, "os_badge")?;
    let badge = super::badge::parse(count, text.as_deref())?;
    api.set_badge(ctx.principal.uid.as_str(), &id, badge);
    Ok(Value::Null)
}

/// The badge of the app whose frame sent the message. The shell names the app from the frame (never from the message). Main only.
fn os_frame_badge(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, count, text): (String, Option<u64>, Option<String>) = (arg(a, "id")?, arg(a, "count")?, arg(a, "text")?);
    authorize_shell(&ctx.label, "os_frame_badge")?;
    app_label(&id)?;
    let badge = super::badge::parse(count, text.as_deref())?;
    api.set_badge(ctx.principal.uid.as_str(), &id, badge);
    Ok(Value::Null)
}

// ---- SVC-APP-2: the keystore's own sheet ------------------------------------------------------------------------------------

/// First use: make the (empty) vault, sealed by `passphrase` (Argon2id, ~0.5 s), and leave it unlocked. Refused when one exists
/// (`already-exists`). UR-FIX-2: the signed-in user's vault (`users/<uid>/vault/` for anyone but the owner), never the owner's.
fn os_keystore_create(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_keystore_create")?;
    let pass = crate::keyvault::Zeroizing::new(take_string(a, "passphrase")?);
    let s = api.core.vault.for_user(&ctx.principal.uid).create(&pass).map_err(|e| e.to_string())?;
    api.keystore_changed(&ctx.principal.uid);
    Ok(json!(s))
}

/// Unlock with the passphrase. Errors start with their code (`wrong-passphrase`, `no-vault`).
fn os_keystore_unlock(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_keystore_unlock")?;
    let pass = crate::keyvault::Zeroizing::new(take_string(a, "passphrase")?);
    // KEEP-OPEN-1: the sheet's box. Only this shell command (the owner's own window, `authorize_shell` above) takes it; no
    // app, agent, MCP tool or script command passes it. Left out = unchecked = today's behaviour.
    let stay_open = arg::<Option<bool>>(a, "stayOpen")?.unwrap_or(false);
    let mine = api.core.vault.for_user(&ctx.principal.uid);
    let s = mine.unlock_stay(&pass, stay_open).map_err(|e| e.to_string())?;
    mine.remember_stay_open(&api.core.paths, stay_open);
    let s = crate::keyvault::VaultStatus { stay_open_choice: stay_open, ..s };
    api.keystore_changed(&ctx.principal.uid);
    Ok(json!(s))
}

/// "Lock now": the keys are wiped from memory.
fn os_keystore_lock(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_keystore_lock")?;
    api.lock_keystore(&ctx.principal.uid);
    Ok(Value::Null)
}

/// The Settings control: `lockAfterMs` and `lockOnOsLock`, each optional. The lock settings are the machine's (os.json): saved
/// through the owner's vault, which applies them to every user's vault. Returns the signed-in user's status.
fn os_keystore_settings(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (lock_after_ms, lock_on_os_lock): (Option<u64>, Option<bool>) = (arg(a, "lockAfterMs")?, arg(a, "lockOnOsLock")?);
    authorize_shell(&ctx.label, "os_keystore_settings")?;
    let mine = api.core.vault.for_user(&ctx.principal.uid);
    let s = api.core.vault.save_settings(&api.core.paths, lock_after_ms, lock_on_os_lock).map(|_| mine.status()).map_err(|e| e.to_string())?;
    api.keystore_changed(&ctx.principal.uid);
    Ok(json!(s))
}

// ---- KEYS-UI-1: signing keys (docs/signing-keys.md) ---------------------------------------------------------------------------

/// The caller's own signing keys, for the OS's own window on this computer only: a browser and a paired computer (both come over
/// the network) and a phone are refused here, whatever their page shows. Each command checks the window and the right first.
fn signing_keys(api: &ShellApi, ctx: &ShellCtx) -> Result<crate::signing::SigningKeys, ShellError> {
    if ctx.transport != crate::Transport::Local || api.hooks().host_kind() != super::HostKind::Desktop {
        return Err(ShellError::new("denied", "signing keys are managed on the computer that keeps them, in BattalionOS itself [denied]"));
    }
    Ok(crate::signing::SigningKeys::of(api.core.vault.for_user(&ctx.principal.uid))?)
}

/// `{keys: [facts]}`. Needs the keystore unlocked.
fn os_signing_keys(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_signing_keys")?;
    authorize_os(&ctx.label, &ctx.principal, "os_signing_keys")?;
    Ok(json!({"keys": signing_keys(api, ctx)?.list()?}))
}

/// A new key of `kind` named `name`.
fn os_signing_key_make(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_signing_key_make")?;
    authorize_os(&ctx.label, &ctx.principal, "os_signing_key_make")?;
    Ok(json!(signing_keys(api, ctx)?.make(arg(a, "kind")?, &arg::<String>(a, "name")?)?))
}

/// A key from a file the person picks in the host's own dialog (never a path from the page). Null when cancelled.
fn os_signing_key_add(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_signing_key_add")?;
    authorize_os(&ctx.label, &ctx.principal, "os_signing_key_add")?;
    let password = crate::keyvault::Zeroizing::new(take_string(a, "password")?);
    let keys = signing_keys(api, ctx)?;
    let (kind, name): (crate::signing::Kind, String) = (arg(a, "kind")?, arg(a, "name")?);
    keys.list()?; // a locked keystore says so before the dialog opens
    let what = super::Pick::File { title: "Choose the key file or its backup".into(), filter: None };
    let Some(path) = api.hooks().pick(&ctx.label, &what)? else { return Ok(Value::Null) };
    Ok(json!(keys.add(kind, &name, std::path::Path::new(&path), &password)?))
}

/// A backup of key `id` in a folder the person picks, sealed by `backupPassphrase`. Null when cancelled.
fn os_signing_key_backup(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_signing_key_backup")?;
    authorize_os(&ctx.label, &ctx.principal, "os_signing_key_backup")?;
    let pass = crate::keyvault::Zeroizing::new(take_string(a, "passphrase")?);
    let own = crate::keyvault::Zeroizing::new(take_string(a, "backupPassphrase")?);
    let keys = signing_keys(api, ctx)?;
    let id: String = arg(a, "id")?;
    let what = super::Pick::Folder { title: "Choose where to keep the backup".into() };
    let Some(folder) = api.hooks().pick(&ctx.label, &what)? else { return Ok(Value::Null) };
    Ok(json!(keys.backup(&id, &pass, &own, std::path::Path::new(&folder))?))
}

/// Forget key `id` (the page warned first).
fn os_signing_key_remove(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_signing_key_remove")?;
    authorize_os(&ctx.label, &ctx.principal, "os_signing_key_remove")?;
    let pass = crate::keyvault::Zeroizing::new(take_string(a, "passphrase")?);
    signing_keys(api, ctx)?.remove(&arg::<String>(a, "id")?, &pass)?;
    Ok(Value::Null)
}

/// `{requests: [offer]}`: the signatures jobs wait for.
fn os_signing_requests(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_signing_requests")?;
    authorize_os(&ctx.label, &ctx.principal, "os_signing_requests")?;
    signing_keys(api, ctx)?;
    Ok(json!({"requests": api.core.armory.sign_pending()}))
}

/// The person's answer to request `rid`. Allow signs with `key` the file whose checksum was shown (`sha256`) and needs the keystore
/// passphrase; the job is handed the signature and the public key. A wrong passphrase leaves the request waiting.
fn os_signing_answer(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_signing_answer")?;
    authorize_os(&ctx.label, &ctx.principal, "os_signing_answer")?;
    let pass = crate::keyvault::Zeroizing::new(take_opt_string(a, "passphrase")?.unwrap_or_default());
    let keys = signing_keys(api, ctx)?;
    let (rid, allow): (String, bool) = (arg(a, "rid")?, arg(a, "allow")?);
    let armory = &api.core.armory;
    let o = armory.sign_pending().into_iter().find(|o| o.rid == rid).ok_or_else(|| "gone: that request was answered already".to_string())?;
    let (state, message, result) = if allow {
        let (key, sha): (String, String) = (arg(a, "key")?, arg(a, "sha256")?);
        match keys.sign(&key, &pass, std::path::Path::new(&o.file), &sha) {
            Ok(s) => ("done", "signed".to_string(), Some(json!({"signature": s.signature, "publicKey": s.public}))),
            Err(e) if e == crate::signing::CHANGED => ("failed", e, None),
            Err(e) => return Err(e.into()),
        }
    } else {
        ("declined", "the owner did not allow this signature".to_string(), None)
    };
    armory.sign_finish(&rid, state, message.clone(), result).map_err(|e| e.to_string())?;
    api.approval_answered_here(rid, "os.signing".into(), allow, state.into());
    if state == "failed" {
        return Err(message.into());
    }
    Ok(json!({"state": state}))
}

// ---- frame files, open with, notices, phone calls -------------------------------------------------------------------------

/// COLL-SYNC-12: true on the phone, where a change inside a collection is marked for its debounced sync round with the PC.
/// PHONE-PARITY-1: only that; which file calls a page may make is the same on every platform (see [`os_frame_fs`]).
fn phone_syncs() -> bool {
    cfg!(bos_mobile)
}

/// May app `id`'s page make native call `cmd`: the one manifest permission of its kind in its installed manifest.
fn frame_allowed(api: &ShellApi, id: &str, cmd: &str) -> Result<(), String> {
    app_label(id).map_err(|e| e.to_string())?;
    let perms = super::manifest::permissions_of(&api.core.paths, id)?;
    super::frame_calls::require(id, &perms, cmd)
}

/// FS-API-1: a file call of an app's page in a frame (`os_fs_list`, `os_fs_stat`, `os_fs_read`, `os_fs_watch`, `os_fs_unwatch`;
/// FS-API-2 the write side, needing `files.write`), under the OS root only (`crate::fs` resolves and checks every path). Needs
/// `files.read` in the installed manifest. A watch's changes go to the shell as `os://frame-fs-changed` `{id, watch, path,
/// change}`, for that app's frame only. Main, or a native window of app `id`.
fn os_frame_fs(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, cmd): (String, String) = (arg(a, "id")?, arg(a, "cmd")?);
    authorize_frame(&ctx.label, "os_frame_fs", &id)?;
    let cmd = crate::fs::COMMANDS.iter().chain(crate::fs::WRITE_COMMANDS).find(|c| **c == cmd).copied().ok_or_else(|| format!("'{cmd}' is not a file call [bad_args]"))?;
    let args = a.get_mut("args").map(Value::take).unwrap_or(Value::Null);
    // OPEN-WITH-1: a file handed to this app by "open with" may be read and stat'ed on its one-file grant, without files.read.
    // PHONE-PARITY-1 (owner: "the OS behaves consistently on all platforms"): the phone answers like the desktop. `files.read` /
    // `files.write` reach the OS root (on a phone its own `<app data>/BattalionOS`), the open-with grant its one file, and an app
    // without them still has its declared collections. Before, a phone refused every app that declared no collection
    // (COLL-SYNC-6's interim scope), so Blog 0.4.2 could not list Collections/authors/records there.
    if let Err(e) = frame_allowed(api, &id, cmd) {
        if !api.opens().get_or_insert_with(Default::default).grant_allows(&mine(ctx.principal.uid.as_str(), &id), cmd, &args) {
            // COLL-SYNC-2: without the whole-root permission, an app still has its declared collections.
            let paths = user_paths(api, ctx);
            let declared = super::manifest::manifest_of(&paths, &id)?.collections;
            if declared.is_empty() {
                return Err(e.into());
            }
            let fs = crate::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
            super::frame_calls::collection_call(&id, &declared, &fs, cmd, &args)?;
        }
    }
    let paths = user_paths(api, ctx);
    // FS-REMOTE-2: `os_fs_roots`, and a call that names a remote root (`args.root`), go to `crate::roots`; the host holds the
    // token and the page sees only the answer. No `root` (or "local") is the code below, unchanged.
    // PAIR-3: and the person's own paired computers (peer roots), never another person's.
    let uid = ctx.principal.uid.as_str();
    let roots = crate::roots::Roots::load(&paths).with_peers(&api.core.peers, &api.core.peer_links, uid);
    if cmd == crate::fs::ROOTS {
        // PAIR-3: `retry: <peer root>` drops that link's socket so the dialer opens a new one now (Files' "Retry"); the answer
        // is the list, with the status as it is now. This app is told each later status change of the person's peer roots.
        match args.get("retry") {
            None | Some(Value::Null) => {}
            Some(Value::String(r)) => {
                let p = roots.peer(r).ok_or_else(|| format!("no paired computer '{}' [no_root]", if crate::roots::valid_id(r) { r.as_str() } else { "?" }))?;
                api.core.peer_links.reconnect(&p.id);
                api.dial_peers();
            }
            Some(_) => return Err("retry must be a root id [bad_args]".into()),
        }
        api.listen_roots(uid, &id);
        return Ok(roots.list());
    }
    let rerr = |e: crate::roots::RootError| e.to_string();
    // FS-REMOTE-3: os_fs_cancel stops this app's cross-root job; a copy or rename with a `toRoot` other than its root is done by
    // the host between the two roots. The same root (or no `toRoot`) is the root's own call, unchanged.
    if cmd == crate::fs::CANCEL {
        return Ok(api.cancel_job(uid, &id, &args)?);
    }
    let mut args = args;
    if crate::xfer::is_move(cmd).is_some() {
        if let Some(to_root) = args.get("toRoot").cloned() {
            let root_id = |v: Option<&Value>| match v {
                None | Some(Value::Null) => Some(crate::roots::LOCAL.to_string()),
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => None,
            };
            roots.target(&json!({"root": to_root})).map_err(rerr)?;
            let (x, y) = (root_id(args.get("root")), root_id(Some(&to_root)));
            if x != y {
                return Ok(api.cross_root(ctx.principal.uid.as_str(), &paths, &roots, &id, cmd, &args)?);
            }
            if let Some(o) = args.as_object_mut() {
                o.remove("toRoot");
            }
        }
    }
    if !matches!(roots.target(&args).map_err(rerr)?, crate::roots::Target::Local) {
        return Ok(api.remote_fs(ctx.principal.uid.as_str(), &paths, &roots, &id, cmd, &args)?);
    }
    // A remote watch id passed to os_fs_unwatch without its root still ends that watch.
    if cmd == crate::fs::UNWATCH {
        if let Some(w) = args.get("watch").and_then(Value::as_str) {
            if api.remote_unwatch(uid, &id, w) {
                return Ok(Value::Null);
            }
        }
    }
    // COLL-SYNC-12: on the phone, a change inside a collection is marked for its debounced round (`sync.run_due`).
    let touched = if phone_syncs() { super::frame_calls::changed_collections(cmd, &args) } else { Vec::new() };
    let fs = crate::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
    let out = api.local_fs_call(&ctx.principal.uid, &paths, &fs, &id, cmd, &args)?;
    // MOD-SYNC-1: marked through the `sync.` module (`sync.local_change`), not the engine. On its own thread: a call that arrives
    // during a swap of the module waits (queued) for it, and the page's answer does not.
    if !touched.is_empty() {
        let bus = api.core.sync_bus_for(&ctx.principal.uid);
        std::thread::spawn(move || {
            for slug in &touched {
                let _ = bus.call("sync.local_change", json!({"slug": slug}));
            }
        });
    }
    if cmd == crate::fs::WATCH {
        api.fs_poller();
    }
    Ok(out)
}

/// FS-API-2: the shell closed app `id`'s frame: its file watches end (the poller stops telling a frame that is gone). Main only.
fn os_frame_fs_close(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_shell(&ctx.label, "os_frame_fs_close")?;
    let uid = ctx.principal.uid.as_str();
    api.drop_fs_watches(uid, &id);
    // OPEN-WITH-1: the one-file grants of "open with" end with the frame.
    api.opens().get_or_insert_with(Default::default).close_app(&mine(uid, &id));
    Ok(Value::Null)
}

/// OPEN-WITH-1: app `id`'s page asks the OS to open a file under the OS root (`os_open_with {path, appId?}`). No permission beyond
/// the path, which must resolve to a file under the root. With `appId` that app (it must declare the type) opens it; else the
/// remembered default for the type; else `{choose: [{id, name, label}], path, ext}` and the shell asks the person, then calls
/// `os_open_with_pick`. Main, or a native window of app `id`.
fn os_frame_open_with(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_frame(&ctx.label, "os_frame_open_with", &id)?;
    app_label(&id)?;
    let args = a.get_mut("args").map(Value::take).unwrap_or(Value::Null);
    let app_id = match args.get("appId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("appId must be an app id [bad_args]".into()),
    };
    let paths = user_paths(api, ctx);
    // The caller must be an installed app; it needs no permission beyond knowing the path.
    super::manifest::permissions_of(&paths, &id)?;
    let fs = crate::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
    let (rel, ext) = crate::openwith::file_to_open(&fs, &args).map_err(|e| format!("{e} [{}]", e.code()))?;
    let apps = api.open_apps();
    let decision = api.core.openwith("openwith.decide", json!({"ext": ext, "appId": app_id, "apps": apps}))?;
    match decision.get("open").and_then(Value::as_str) {
        Some(target) => Ok(api.deliver_open(ctx.principal.uid.as_str(), target, &rel)?),
        None => Ok(json!({"choose": decision["choose"], "path": rel, "ext": ext})),
    }
}

/// OPEN-WITH-1: the person chose app `appId` in the shell's chooser for file `path`; `always` remembers it for the type. The app
/// must still open the type. Main only.
fn os_open_with_pick(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (path, app_id, always): (String, String, Option<bool>) = (arg(a, "path")?, arg(a, "appId")?, arg(a, "always")?);
    authorize_shell(&ctx.label, "os_open_with_pick")?;
    let fs = crate::fs::open_for(&user_paths(api, ctx)).map_err(|e| format!("{e} [{}]", e.code()))?;
    let (rel, ext) = crate::openwith::file_to_open(&fs, &json!({ "path": path })).map_err(|e| format!("{e} [{}]", e.code()))?;
    api.core.openwith("openwith.decide", json!({"ext": ext, "appId": app_id, "apps": api.open_apps()}))?;
    if always == Some(true) {
        api.core.openwith("openwith.set", json!({"ext": ext, "app": app_id}))?;
    }
    Ok(api.deliver_open(ctx.principal.uid.as_str(), &app_id, &rel)?)
}

/// OPEN-WITH-1: the files handed to app `id` by "open with" since it last asked (`os_open_file_take`): paths under the OS root,
/// oldest first, each given once. Main, or a native window of app `id`.
fn os_frame_open_file_take(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_frame(&ctx.label, "os_frame_open_file_take", &id)?;
    app_label(&id)?;
    Ok(json!(api.opens().get_or_insert_with(Default::default).take(&mine(ctx.principal.uid.as_str(), &id))))
}

/// Show a notice for the app of the frame (`os_notify` on the desktop). OS-NOTIFY-1: it shows inside BattalionOS, never as a host
/// OS toast: the shell hears `os://os-notice` `{id, app, title, text, tag, route}` (the main window only) and draws a toast and a
/// tray row. Needs `notifications`; at most `NOTIFY_PER_MINUTE` a minute per app. PUSH-1: also queued for the paired phones.
fn os_frame_notify(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_frame(&ctx.label, "os_frame_notify", &id)?;
    app_label(&id)?;
    let (perms, name) = super::manifest::permissions_and_name(&api.core.paths, &id)?;
    super::frame_calls::require(&id, &perms, super::frame_calls::NOTIFY)?;
    let n = super::frame_calls::notice(&a.get("args").cloned().unwrap_or(Value::Null))?;
    // UNIFY-4: the in-OS notice is the shell's on every host (a phone's screen shows it too); the phone's own system notification
    // stays the app slot's (`os_frame_phone_call`). The push to paired phones is the pcRepo role's: off on a phone, so a no-op there.
    super::frame_calls::take_notice(&id)?;
    let _ = api.core.pc_repo.notify(&super::phone_notice(&id, &name, &n));
    // To the shell only: another app's window never hears this app's notice.
    api.emit_user_to(ctx.principal.uid.as_str(), "main", super::events::OS_NOTICE, super::os_notice(&id, &name, &n));
    Ok(Value::Null)
}

/// AND-4: a native call of an app's page on a phone (`os_pick_folder`, `os_pick_file`, `os_open_external`, `os_notify`,
/// `os_phone_call`, `os_scan_code`). The host checks the app's installed manifest and the arguments; the shell then hands `{call,
/// args}` to the app's own slot. Main only.
fn os_frame_phone_call(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, cmd): (String, String) = (arg(a, "id")?, arg(a, "cmd")?);
    authorize_shell(&ctx.label, "os_frame_phone_call")?;
    app_label(&id)?;
    let perms = super::manifest::permissions_of(&api.core.paths, &id)?;
    let out = super::frame_calls::phone_call(&id, &perms, &cmd, &a.get("args").cloned().unwrap_or(Value::Null))?;
    // REF-NOTE-2: a phone notice counts against the same per-app rate as a desktop one.
    if cmd == super::frame_calls::NOTIFY {
        super::frame_calls::take_notice(&id)?;
    }
    Ok(out)
}

// ---- UNIFY-4: pickers, install from a folder, a linked repo, the default browser (were DESKTOP_ONLY) --------------------------

/// A frame's picker call (`os_frame_pick_file` / `_folder`, the page's `os_pick_file` / `os_pick_folder`) for app `id`, its
/// caller already checked (the shell names the app; a native window speaks for its own app only): the app must hold `files.user`; then the host's own picker
/// ([`ShellHooks::pick`](super::ShellHooks::pick)) over the calling window. The path, or null when cancelled.
fn frame_pick(api: &ShellApi, ctx: &ShellCtx, a: &mut Value, id: &str, folder: bool) -> R {
    app_label(id)?;
    let perms = super::manifest::permissions_of(&api.core.paths, id)?;
    let call = if folder { super::frame_calls::PICK_FOLDER } else { super::frame_calls::PICK_FILE };
    super::frame_calls::require(id, &perms, call)?;
    let title: Option<String> = arg(a, "title")?;
    let what = if folder {
        super::Pick::Folder { title: super::frame_calls::dialog_title(title.as_deref(), "Choose a folder") }
    } else {
        super::Pick::File { title: super::frame_calls::dialog_title(title.as_deref(), "Choose a file"), filter: None }
    };
    Ok(json!(api.hooks().pick(&ctx.label, &what)?))
}

/// Choose one file for the app of the frame (`os_pick_file`): the path, or null when cancelled. Needs `files.user`. A server
/// answers `client_picks` (the browser's in-app picker, WEB-6).
fn os_frame_pick_file(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_frame(&ctx.label, "os_frame_pick_file", &id)?;
    frame_pick(api, ctx, a, &id, false)
}

/// Choose a folder for the app of the frame (`os_pick_folder`): the path, or null when cancelled. Needs `files.user`. A phone has
/// no general folder pick: its hook answers `not_available`.
fn os_frame_pick_folder(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_frame(&ctx.label, "os_frame_pick_folder", &id)?;
    frame_pick(api, ctx, a, &id, true)
}

/// Open a link in the default browser for the app of the frame (`os_open_external`). http, https and mailto only. Needs
/// `network`. Null when the host opened it; `{client_opens: url}` from a host with no browser of its own (a server): the client
/// opens it.
fn os_frame_open_external(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, url): (String, String) = (arg(a, "id")?, arg(a, "url")?);
    authorize_frame(&ctx.label, "os_frame_open_external", &id)?;
    app_label(&id)?;
    let perms = super::manifest::permissions_of(&api.core.paths, &id)?;
    super::frame_calls::require(&id, &perms, super::frame_calls::OPEN_EXTERNAL)?;
    let url = super::frame_calls::external_link(&url)?;
    if api.hooks().open_external(&url)? {
        Ok(Value::Null)
    } else {
        Ok(json!({ "client_opens": url }))
    }
}

/// The path a shell command acts on (`os_install_from_folder`, `os_local_repo_link`): the caller's `path`, else the host's picker
/// (`what`). On this device a path is the device's own. Over the network it is a path in the caller's own Files (an uploaded
/// package, WEB-6), resolved and checked there (a path out of the root is refused): a browser never names the server's folders.
/// `Ok(None)`: the person cancelled the picker. Answers (the path to act on, the path to give back in a `confirm`).
fn shell_path(api: &ShellApi, ctx: &ShellCtx, path: Option<String>, what: super::Pick) -> Result<Option<(String, String)>, ShellError> {
    let Some(path) = path else {
        return Ok(api.hooks().pick(&ctx.label, &what)?.map(|p| (p.clone(), p)));
    };
    Ok(Some(caller_path(api, ctx, path)?))
}

/// SEC-ARMORY-PATH: the one path rule of every command that reads a path the caller names (`os_install_from_folder`,
/// `os_local_repo_link`, `os_armory_install_from_folder`, `os_armory_local_repo_link`). On this device it is the device's own path. Over the network it is
/// a path in the caller's own Files, resolved and checked there before anything reads it (one that leaves the root, or names
/// the server's own folders, is refused by the Files rules). Answers (the path to act on, the path to give back).
fn caller_path(api: &ShellApi, ctx: &ShellCtx, path: String) -> Result<(String, String), String> {
    if ctx.transport == crate::Transport::Local {
        return Ok((path.clone(), path));
    }
    let real = files_path(api, ctx, &path)?;
    Ok((real, path))
}

/// `path` in the caller's own Files, resolved and checked by the Files rules (one that leaves the root is refused): the real path.
fn files_path(api: &ShellApi, ctx: &ShellCtx, path: &str) -> Result<String, String> {
    let fs = crate::fs::open_for(&user_paths(api, ctx)).map_err(|e| format!("{e} [{}]", e.code()))?;
    // FS-PRIVATE-1: opened, not only joined: a link or a short name must not lead into a private folder or out of the root.
    let real = fs.real_path(path).map_err(|e| format!("{e} [{}]", e.code()))?;
    Ok(real.to_string_lossy().into_owned())
}

/// The body of an install from a folder once the caller's path is checked ([`caller_path`]): a confirm gives back the path the
/// caller named (over the network its Files path, never the server's own).
fn install_given(api: &ShellApi, ctx: &ShellCtx, (real, given): (String, String), allow_unsigned: Option<bool>, replace_catalog: Option<bool>) -> Result<Value, String> {
    let mut out = api.install_from_folder(ctx.principal.uid.as_str(), real.clone(), allow_unsigned, replace_catalog)?;
    // TRUST-1: a different-source prompt names the package as the caller knows it too, never the server's own path.
    if out.get("source").and_then(Value::as_str) == Some(real.as_str()) {
        out["source"] = Value::String(given.clone());
        if let Some(m) = out.get("message").and_then(Value::as_str).map(|m| m.replace(real.as_str(), &given)) {
            out["message"] = Value::String(m);
        }
    }
    if let Some(p) = out.get_mut("path") {
        *p = Value::String(given);
    }
    Ok(out)
}

/// "Install from folder...": `path` (else the picker: a folder, or a package file with `file`). The answer is `{ok, id, version,
/// from, signing}`, `{cancelled}`, or `{confirm: "unsigned"|"replacesCatalog"|.., message, path}`: call again with that `path` and
/// `allowUnsigned` / `replaceCatalog` once the person agreed. On a server `path` is an uploaded package in the caller's Files.
fn os_install_from_folder(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_install_from_folder")?;
    authorize_os(&ctx.label, &ctx.principal, "os_install_from_folder")?;
    // DEV-INSTALL-1: on a phone a package file comes from outside (open with, share, the picker), so it needs Developer installs.
    if api.hooks().host_kind() == super::HostKind::Mobile && !api.core.armory.developer_installs() {
        return Err("turn on Developer installs (Armory > Your PC) to install an app from a file [developer_installs_off]".into());
    }
    let (path, file): (Option<String>, Option<bool>) = (arg(a, "path")?, arg(a, "file")?);
    let (allow_unsigned, replace_catalog): (Option<bool>, Option<bool>) = (arg(a, "allowUnsigned")?, arg(a, "replaceCatalog")?);
    let accept: Option<super::apps::Accept> = arg(a, "accept")?;
    api.accept_source(None, accept.as_ref())?;
    let title = "Install an app from a folder".to_string();
    let what = if file.unwrap_or(false) { super::Pick::File { title, filter: Some(("BattalionOS app package".into(), vec!["bosapp".into()])) } } else { super::Pick::Folder { title } };
    let Some(checked) = shell_path(api, ctx, path, what)? else { return Ok(json!({"cancelled": true})) };
    Ok(install_given(api, ctx, checked, allow_unsigned, replace_catalog)?)
}

/// Add a folder kept elsewhere (a local checkout with catalog.json) as a local repo: `path`, else the folder picker.
fn os_local_repo_link(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_local_repo_link")?;
    authorize_os(&ctx.label, &ctx.principal, "os_local_repo_link")?;
    let (name, path, in_files): (String, Option<String>, Option<bool>) = (arg(a, "name")?, arg(a, "path")?, arg(a, "inFiles")?);
    // LOCALREPO-PHONE-1: `inFiles`: `path` is a folder of the caller's own Files (the in-app picker's answer on a phone), resolved
    // and checked by the Files rules like a path over the network.
    if let (Some(path), Some(true)) = (path.as_ref(), in_files) {
        return Ok(api.local_repo_link(name, files_path(api, ctx, path)?)?);
    }
    let what = super::Pick::Folder { title: "Choose a local repo folder (with catalog.json)".into() };
    let Some((real, _)) = shell_path(api, ctx, path, what)? else { return Ok(json!({"cancelled": true})) };
    Ok(api.local_repo_link(name, real)?)
}

// ---- the person's answers (OS-APPROVE-REMOTE-1: each goes through approval_answered_here) ------------------------------------

/// The person answered the origin sheet `rid` (Allow / Don't allow). The sheet only lets Allow through for a local or plain-http
/// origin once its warning is ticked. Main only.
fn os_net_origin_answer(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (rid, allow): (String, bool) = (arg(a, "rid")?, arg(a, "allow")?);
    authorize_shell(&ctx.label, "os_net_origin_answer")?;
    let sent = api.net_prompt_answer(Some(ctx.principal.uid.as_str()), &rid, allow);
    // OS-APPROVE-REMOTE-1: answered on the PC: audited, and the phones' requests close live (first come).
    if sent {
        api.approval_answered_here(rid, String::new(), allow, if allow { "allowed" } else { "declined" }.into());
    }
    Ok(json!(sent))
}

/// OS-ASK-QUEUE-5: the open requests of the person at this window, oldest first (what the ask window shows). Main only.
fn os_ask_list(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_ask_list")?;
    Ok(json!(api.asks().open_of(&ctx.principal.uid)))
}

/// OS-ASK-QUEUE-5: the person's answer to request `id` (`answer`: `{decline?, values, keep}`). The only door to answering: the shell
/// window, for a request of its own person; no app, agent or request can call it. A hidden value in `values` is handed over or
/// saved by the queue and is not in the reply. Main only.
fn os_ask_reply(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    let answer: crate::asks::Answer = arg(a, "answer")?;
    authorize_shell(&ctx.label, "os_ask_reply")?;
    let r = api.asks().answer(&ctx.principal.uid, &id, answer).map_err(|e| format!("{}: {}", e.code, e.message))?;
    Ok(json!(r))
}

/// The person's click on an action prompt: `approve` hands the call to the app, else the app is never asked. Only the shell
/// window may call this; no request, agent or app can.
fn os_action_answer(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (rid, approve): (String, bool) = (arg(a, "rid")?, arg(a, "approve")?);
    authorize_shell(&ctx.label, "os_action_answer")?;
    // The plan never came (the app's page was not taking calls): Allow on the exact arguments, with the reason kept on the record.
    if approve {
        if let Some(why) = a.get("planGaveUp").and_then(Value::as_str) {
            api.core.armory.action_plan_gave_up(&rid, why).map_err(|e| e.to_string())?;
        }
    }
    // ALWAYS-ALLOW-1: "Always allow" makes the standing rule first (refused for an action on the never list), then Allow runs.
    if approve && a.get("always").and_then(Value::as_bool) == Some(true) {
        api.core.armory.action_rule_add(&rid, super::engine_actions::now_ms()).map_err(|e| e.to_string())?;
    }
    let (r, handed) = api.core.armory.action_answer(&rid, approve).map_err(|e| e.to_string())?;
    // OS-APPROVE-REMOTE-1: answered on the PC: audited, and the phones' requests close live (first come).
    let outcome = if handed.is_some() { "handed".to_string() } else { r.state.clone() };
    api.approval_answered_here(rid, r.id.clone().unwrap_or_default(), approve, outcome);
    if let Some(o) = handed {
        api.deliver_action(ctx.principal.uid.as_str(), &o.id);
    }
    Ok(json!(r))
}

/// ALWAYS-ALLOW-1: the standing rules the person made with "Always allow" (Settings lists them).
fn os_action_rules(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_action_rules")?;
    Ok(json!(api.core.armory.action_rules()))
}

/// ALWAYS-ALLOW-1: Settings' Remove: the next request of that agent for that action asks the person again.
fn os_action_rule_remove(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (agent, id, action): (String, String, String) = (arg(a, "agent")?, arg(a, "id")?, arg(a, "action")?);
    authorize_shell(&ctx.label, "os_action_rule_remove")?;
    let removed = api.core.armory.action_rule_remove(&agent, &id, &action).map_err(|e| e.to_string())?;
    Ok(json!({"removed": removed}))
}

/// App `id`'s page answers action call `rid` (`os_app_action_done {rid, ok, result?, error?}`); the agent reads it. Only the app
/// the request named may answer, and only a call handed to it. CM-UI2: the answer to a preview call is the plan; the request stays
/// waiting and the shell's prompt reads it again (`os://action-request`). Main, or a native window of app `id`.
fn os_frame_action_done(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id: String = arg(a, "id")?;
    authorize_frame(&ctx.label, "os_frame_action_done", &id)?;
    app_label(&id)?;
    let args = a.get_mut("args").map(Value::take).unwrap_or(Value::Null);
    let rid = args.get("rid").and_then(Value::as_str).ok_or("os_app_action_done needs rid [bad_args]")?.to_string();
    let ok = args.get("ok").and_then(Value::as_bool).ok_or("os_app_action_done needs ok [bad_args]")?;
    let outcome = if ok { Ok(args.get("result").cloned().unwrap_or(Value::Null)) } else { Err(args.get("error").and_then(Value::as_str).unwrap_or("the app reported a failure").to_string()) };
    let r = api.action_answered(ctx.principal.uid.as_str(), &id, &rid, outcome).map_err(|e| format!("{e} [wrong_state]"))?;
    Ok(json!({"state": r.state}))
}

/// The person's click on a personal app prompt: `approve` installs (or updates) it, else nothing is installed. Only the shell
/// window may call this; no request, agent or app can.
fn os_personal_answer(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (rid, approve): (String, bool) = (arg(a, "rid")?, arg(a, "approve")?);
    authorize_shell(&ctx.label, "os_personal_answer")?;
    let r = api.core.armory.personal_answer(&rid, approve);
    // REMOTE-APPROVE-1: answered on the PC: audited, and the phones' requests closed (first come).
    let outcome = match &r {
        Ok(x) if x.state == "approved" => "installed".to_string(),
        Ok(x) => x.state.clone(),
        Err(_) => "failed".to_string(),
    };
    let app_id = r.as_ref().ok().and_then(|x| x.id.clone()).unwrap_or_default();
    api.approval_answered_here(rid, app_id, approve, outcome);
    let r = r.map_err(|e| e.to_string())?;
    if let (Some(id), "approved") = (&r.id, r.state.as_str()) {
        // PERSONAL-UPDATE-HANG-1: an update reopens the app's open window on the new version, as the Armory's update does.
        api.after_change(ctx.principal.uid.as_str(), super::change_of(id, r.from.as_deref(), r.version.as_deref()));
    }
    Ok(json!(r))
}

/// COLL-SYNC-4: the person's Allow / Decline on a phone's request to sync collection `slug`. Only the shell window may call this;
/// no phone, app or agent can (a phone answers only with a decision signed by its own key, `POST /v1/approvals/answer`).
fn os_pc_collection_answer(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (device_id, slug, allow): (String, String, bool) = (arg(a, "deviceId")?, arg(a, "slug")?, arg(a, "allow")?);
    authorize_shell(&ctx.label, "os_pc_collection_answer")?;
    authorize_os(&ctx.label, &ctx.principal, "os_pc_collection_answer")?;
    let prompt = api.core.pc_repo.collection_prompts().into_iter().find(|p| p.device_id == device_id && p.slug == slug);
    let state = api.core.pc_repo.answer_collection(&device_id, &slug, allow).map_err(|e| e.to_string())?;
    // OS-APPROVE-REMOTE-1: the PC's own click goes through the one approval service (audited; every phone's request closes).
    if let Some(p) = prompt {
        api.approval_answered_here(p.rid, p.app_id, allow, state.clone());
    }
    api.collection_events(ctx.principal.uid.as_str());
    Ok(json!({"state": state}))
}

// ---- BOS-ARMORY-APP-1: the Armory app's calls ------------------------------------------------------------------------------

/// An Armory page call (`os_armory_*`, [`super::armory_calls`]) of app `id` (the app of the calling frame: the shell names it, a
/// native window speaks for its own app only). The app must hold `armory.manage` and be installed signed by the OS key; then the
/// body of the shell command of the same job runs. The page picks folders and files itself (`os_pick_folder` / `os_pick_file`),
/// so `os_armory_install_from_folder` and `os_armory_local_repo_link` take a `path`.
fn os_frame_armory(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, cmd): (String, String) = (arg(a, "id")?, arg(a, "cmd")?);
    authorize_frame(&ctx.label, "os_frame_armory", &id)?;
    let holds = api.core.armory.holds_privileged(&id, battalion_app_api::manifest::PERM_ARMORY_MANAGE);
    super::armory_calls::require(&id, holds, &cmd)?;
    let args = a.get_mut("args").map(Value::take).unwrap_or(Value::Null);
    person_may_armory(api, ctx, &cmd, &args)?;
    if super::armory_calls::PC_COMMANDS.contains(&cmd.as_str()) {
        let holds_pc = api.core.armory.holds_privileged(&id, battalion_app_api::manifest::PERM_ARMORY_PC);
        super::armory_calls::needs_pc(&id, holds_pc, &cmd)?;
    }
    Ok(armory_call(api, ctx, &cmd, &args)?)
}

/// BUG-HUNT-2: may this person make Armory call `cmd`? Their role's right for the same job in the shell, or the app is one they
/// installed for themselves alone.
fn person_may_armory(api: &ShellApi, ctx: &ShellCtx, cmd: &str, args: &Value) -> Result<(), ShellError> {
    use super::armory_calls as c;
    let who = &ctx.principal;
    let own = || c::ON_ONE_APP.contains(&cmd) && who.holds("os.apps.install.self") && c::text(args, "app").is_some_and(|app| api.core.armory.installed_by(&app, who));
    // Reading the switch is anyone's; turning it on lets unreviewed builds in.
    let switch = cmd == c::DEVELOPER_INSTALLS && c::flag(args, "on").is_some() && !who.holds("os.trust");
    if !switch && (c::twin(cmd).is_some_and(|t| super::access::person_may(who, t)) || own()) {
        return Ok(());
    }
    Err(ShellError::new("denied", "Your account may not do that on this computer. Ask its owner. [denied]"))
}

/// TRUST-1: the `accept` of an Armory call (`{source, fingerprint}`, `id` for a folder install), when given.
fn accepted(args: &Value) -> Result<Option<super::apps::Accept>, String> {
    match args.get("accept") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone()).map(Some).map_err(|e| format!("accept: {e}")),
    }
}

/// The dispatch of one checked Armory call to the shell command bodies.
fn armory_call(api: &ShellApi, ctx: &ShellCtx, cmd: &str, args: &Value) -> Result<Value, String> {
    use super::armory_calls::{self as c, flag, need, text};
    let target = || need(args, "app", cmd);
    match cmd {
        c::LIST => api.list_apps(&ctx.principal),
        c::CATALOG => catalog(api),
        c::INSTALL => {
            let id = target()?;
            api.accept_source(Some(&id), accepted(args)?.as_ref())?;
            api.install_app(&ctx.principal, id, text(args, "channel"))
        }
        c::UPDATE => {
            let id = target()?;
            api.accept_source(Some(&id), accepted(args)?.as_ref())?;
            api.update_app(ctx.principal.uid.as_str(), id, flag(args, "now"))
        }
        c::UPDATE_LATER => api.update_later(ctx.principal.uid.as_str(), target()?),
        c::ROLLBACK => api.rollback_app(ctx.principal.uid.as_str(), target()?),
        c::REMOVE => api.remove_app(&ctx.principal, target()?),
        c::SET_CHANNEL => api.set_app_channel(ctx.principal.uid.as_str(), target()?, need(args, "channel", cmd)?).map(|()| Value::Null),
        c::SWITCH_SOURCE => api.switch_app_source(ctx.principal.uid.as_str(), target()?, need(args, "source", cmd)?, need(args, "fingerprint", cmd)?),
        c::UPDATE_LOCAL => api.update_app_local(ctx.principal.uid.as_str(), target()?, need(args, "source", cmd)?, text(args, "fingerprint")),
        c::BACK_TO_RELEASE => api.app_back_to_release(ctx.principal.uid.as_str(), target()?),
        // SEC-ARMORY-PATH: the same path rule as os_install_from_folder, checked before the Armory reads anything.
        c::INSTALL_FROM_FOLDER => api.accept_source(None, accepted(args)?.as_ref()).and_then(|()| install_given(api, ctx, caller_path(api, ctx, need(args, "path", cmd)?)?, flag(args, "allowUnsigned"), flag(args, "replaceCatalog"))),
        c::LOCAL_REPOS => Ok(local_repos(api)),
        c::LOCAL_REPO_ADD => local_repo_add(api, need(args, "name", cmd)?),
        c::LOCAL_REPO_RENAME => local_repo_rename(api, need(args, "name", cmd)?, need(args, "newName", cmd)?),
        c::LOCAL_REPO_REMOVE => local_repo_remove(api, need(args, "name", cmd)?),
        // SEC-ARMORY-PATH: the same path rule again; the Armory reads the folder only once it is the caller's own.
        c::LOCAL_REPO_LINK => api.local_repo_link(need(args, "name", cmd)?, caller_path(api, ctx, need(args, "path", cmd)?)?.0),
        // The OS's own update: the host's updater (the desktop's MSI updater, Android's); a host without one refuses.
        c::OS_STATE | c::OS_CHECK | c::OS_SET_CHANNEL | c::OS_INSTALL => api.hooks().os_update_call(cmd, args),
        // "Open" on an app's page: the shell opens it as from its icon (the `--open` hand-off, BOS-19).
        c::OPEN => {
            let id = target()?;
            app_label(&id).map_err(|e| e.to_string())?;
            *api.core.open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
            api.emit_user(ctx.principal.uid.as_str(), super::events::OPEN_REQUEST, ());
            Ok(Value::Null)
        }
        // ARMORY-PC-1: Your PC in the Armory app.
        c::PC_SOURCES => Ok(pc_sources(api)),
        c::PC_PAIR_CHECK => pc_pair_check(&need(args, "payload", cmd)?),
        c::PC_PAIR => pc_pair(api, need(args, "payload", cmd)?, text(args, "deviceName")),
        c::PC_UNPAIR => pc_unpair(api, need(args, "id", cmd)?),
        c::PC_AUTO_UPDATE => api.pc_auto_update(ctx.principal.uid.as_str()),
        c::DEVELOPER_INSTALLS => developer_installs(api, flag(args, "on")),
        _ => Err(format!("'{cmd}' is not an Armory call")),
    }
}

// ---- WEB-7: telemetry (the System view) -------------------------------------------------------------------------------

/// The settings the view shows, the live minute and the histogram bounds.
fn os_telemetry_get(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_telemetry_get")?;
    authorize_os(&ctx.label, &ctx.principal, "os_telemetry_get")?;
    let t = api.telemetry();
    let s = t.settings();
    Ok(json!({
        "on": t.is_on(),
        "settings": {"enabled": s.enabled, "sampleMs": s.sample_ms, "retainDays": s.retain_days, "maxMb": s.max_mb, "prometheus": s.prometheus},
        "bucketMs": s.bucket_ms,
        "now": t.now(),
        "canChange": ctx.principal.holds("os.settings"),
    }))
}

/// The written minutes of `[from, to)` (seconds), grouped by `minute`, `hour` or `day`.
fn os_telemetry_range(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_telemetry_range")?;
    authorize_os(&ctx.label, &ctx.principal, "os_telemetry_range")?;
    let (from, to, group): (Option<u64>, Option<u64>, Option<String>) = (arg(a, "from")?, arg(a, "to")?, arg(a, "group")?);
    let t = api.telemetry();
    Ok(json!({"lines": t.range(from.unwrap_or(0), to.unwrap_or(u64::MAX), group.as_deref().unwrap_or("minute")), "bucketMs": t.settings().bucket_ms}))
}

/// Switch the sampler or change its retention (only the keys of `telemetry::EDITABLE`).
fn os_telemetry_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_telemetry_set")?;
    authorize_os(&ctx.label, &ctx.principal, "os_telemetry_set")?;
    let changes = a.as_object().cloned().unwrap_or_default();
    api.telemetry().set(&changes).map_err(|e| ShellError::new("bad_args", e))?;
    Ok(json!({"on": api.telemetry().is_on()}))
}

/// "Clear telemetry": delete the folder (the sampler keeps its setting).
fn os_telemetry_clear(api: &ShellApi, ctx: &ShellCtx, _a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_telemetry_clear")?;
    authorize_os(&ctx.label, &ctx.principal, "os_telemetry_clear")?;
    api.telemetry().clear().map_err(|e| ShellError::new("io", e.to_string()))?;
    Ok(Value::Null)
}
