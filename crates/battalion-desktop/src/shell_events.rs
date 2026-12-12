// SPDX-License-Identifier: MPL-2.0
//! WEB-1B: how a shell event (`battalion_host::shell::ShellApi::emit`, on the OS's one event log) reaches the desktop's webviews.
//! The bodies of the moved commands no longer hold the `AppHandle`: they publish `os://...` events, and the one listener the
//! desktop sets at setup (`commands::set_app_handle`) emits each to Tauri by [`tauri_target`]: the same name and payload the
//! Tauri command emitted before, to every webview, or with `emit_to` to the one window it named. Pure, so tested with no window.

use battalion_host::caps::Event;
use serde_json::Value;

/// Where shell event `e` goes on Tauri: `(window, name, payload)`, `window` `None` = every webview (`emit`), `Some(label)` = that
/// one (`emit_to`). `None` for an event that is not the shell's (an app's process-part events stay on the capability bus).
pub fn tauri_target(e: &Event) -> Option<(Option<&str>, &str, &Value)> {
    let to = e.shell.as_ref()?;
    Some((to.window.as_deref(), e.kind.as_str(), &e.data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_host::shell::{CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// A shell on a temp home with no window and no capability server, its events heard as the desktop's listener hears them.
    fn shell(home: &std::path::Path) -> (Arc<ShellApi>, Arc<Mutex<Vec<(Option<String>, String, Value)>>>) {
        let paths = battalion_host::Paths::new(home.join("os"));
        paths.ensure().unwrap();
        let sup = battalion_host::Supervisor::new(paths.clone());
        let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
        let (who, login, _) = battalion_host::auth::start(&paths);
        let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.1.0"));
        let core = ShellCore::new(CoreParts {
            paths: paths.clone(),
            sup,
            sups,
            session: battalion_host::Session::new(who),
            login,
            auth: battalion_host::auth::Providers::shipped(),
            armory,
            pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
            vault: battalion_host::keyvault::KeyVault::open(&paths),
            cap_dispatch: None,
            net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
            openwith: battalion_host::modules::openwith_slot(&paths),
            catalog: battalion_host::modules::openwith_slot(&paths),
        });
        let api = ShellApi::new(core, battalion_host::caps::Events::new(16), Box::new(NoHooks));
        let heard: Arc<Mutex<Vec<(Option<String>, String, Value)>>> = Arc::default();
        let h = heard.clone();
        api.events().listen(Arc::new(move |e: &Event| {
            if let Some((w, name, payload)) = tauri_target(e) {
                h.lock().unwrap().push((w.map(str::to_string), name.to_string(), payload.clone()));
            }
        }));
        (api, heard)
    }

    fn main_ctx() -> ShellCtx {
        ShellCtx { principal: battalion_host::Principal::owner(), label: "main".into(), transport: battalion_host::Transport::Local }
    }

    /// An event emitted by a moved command reaches the desktop listener unchanged: `os_frame_badge` (was `paint_badge`'s
    /// `app.emit(BADGE, {id, badge})`) and `os_keystore_lock` (was `keystore_changed`'s `app.emit(KEYSTORE, status)`): the same
    /// name, the same payload, to every webview. A repeat that changes nothing emits nothing, as before.
    #[test]
    fn web_1b_a_moved_commands_event_reaches_the_listener_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let (api, heard) = shell(d.path());
        api.call(&main_ctx(), "os_frame_badge", json!({"id": "example-a", "count": 3})).unwrap();
        api.call(&main_ctx(), "os_frame_badge", json!({"id": "example-a", "count": 3})).unwrap();
        api.call(&main_ctx(), "os_frame_badge", json!({"id": "example-a", "text": ""})).unwrap();
        api.call(&main_ctx(), "os_keystore_lock", json!({})).unwrap();
        let heard = heard.lock().unwrap();
        assert_eq!(heard[0], (None, crate::events::BADGE.to_string(), json!({"id": "example-a", "badge": "3"})));
        assert_eq!(heard[1], (None, crate::events::BADGE.to_string(), json!({"id": "example-a", "badge": null})));
        assert_eq!(heard[2].1, crate::events::KEYSTORE);
        assert_eq!(heard[2].2, json!(api.core.vault.status()), "the keystore event carries the status, as os_keystore_status answers it");
        assert_eq!(heard.len(), 3);
    }

    /// An event for one window (`emit_to("main", ..)`) keeps its window; an app's own event is not the webviews'.
    #[test]
    fn web_1b_a_window_event_keeps_its_window_and_app_events_stay_on_the_bus() {
        let d = tempfile::tempdir().unwrap();
        let (api, heard) = shell(d.path());
        api.emit_to("main", crate::events::OS_NOTICE, json!({"id": "a"}));
        api.events().publish("keystore", json!({}));
        api.events().publish_to("example-a", "schedule", json!({}));
        let heard = heard.lock().unwrap();
        assert_eq!(*heard, vec![(Some("main".to_string()), crate::events::OS_NOTICE.to_string(), json!({"id": "a"}))]);
    }
}
