// SPDX-License-Identifier: MPL-2.0
//! TRAY-APPS-1: the tray's "Apps" submenu, as a model with no GUI: one item per installed app (its name, sorted by name), or
//! "No apps installed". A click opens the app in its own window (`app-<id>`), or focuses it when it is open: never the desktop
//! window. `front::tray` turns the model into the Tauri menu and rebuilds it after every install, update and remove.

/// Menu ids of app items start with this; the rest is the app id.
pub const APP_ITEM_PREFIX: &str = "bos-app:";
/// The disabled item shown when no app is installed.
pub const NO_APPS_ID: &str = "bos-apps-none";
pub const NO_APPS_TEXT: &str = "No apps installed";

/// One installed app as the Armory lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledEntry {
    pub id: String,
    pub name: Option<String>,
    pub state: String,
    pub icon: Option<std::path::PathBuf>,
}

/// One item of the submenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub menu_id: String,
    pub text: String,
    pub enabled: bool,
    pub icon: Option<std::path::PathBuf>,
}

/// The submenu's items: every installed app (an app being removed is left out), its name (else its id), sorted by name
/// (case-insensitive, then id); or the one disabled "No apps installed".
pub fn items(list: &[InstalledEntry]) -> Vec<Item> {
    let mut v: Vec<Item> = list
        .iter()
        .filter(|a| a.state != "removing")
        .map(|a| Item {
            menu_id: format!("{APP_ITEM_PREFIX}{}", a.id),
            text: a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| a.id.clone()),
            enabled: true,
            icon: a.icon.clone(),
        })
        .collect();
    v.sort_by(|a, b| a.text.to_lowercase().cmp(&b.text.to_lowercase()).then_with(|| a.menu_id.cmp(&b.menu_id)));
    if v.is_empty() {
        v.push(Item { menu_id: NO_APPS_ID.into(), text: NO_APPS_TEXT.into(), enabled: false, icon: None });
    }
    v
}

/// The app a tray menu id names, if it is an app item.
pub fn app_of_menu_id(id: &str) -> Option<&str> {
    id.strip_prefix(APP_ITEM_PREFIX).filter(|s| !s.is_empty())
}

/// What the tray may do to windows when an app item is clicked. The desktop window is deliberately absent from it.
pub trait AppWindows {
    /// The app's own window is open.
    fn is_open(&self, id: &str) -> bool;
    /// Show and focus the app's open window.
    fn focus(&self, id: &str) -> Result<(), String>;
    /// Start the app if it is stopped (an app with no process: nothing to do).
    fn start(&self, id: &str);
    /// Open the app's own window.
    fn open(&self, id: &str) -> Result<(), String>;
}

/// Open-or-focus: an open window is focused (no duplicate); else the app is started and its own window opened.
pub fn open_or_focus(w: &dyn AppWindows, id: &str) -> Result<(), String> {
    if w.is_open(id) {
        return w.focus(id);
    }
    w.start(id);
    w.open(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn e(id: &str, name: Option<&str>, state: &str) -> InstalledEntry {
        InstalledEntry { id: id.into(), name: name.map(Into::into), state: state.into(), icon: None }
    }

    #[test]
    fn one_item_per_app_sorted_by_name() {
        let v = items(&[e("zz", Some("calendar"), "stopped"), e("bb", Some("Blog"), "running"), e("aa", None, "stopped")]);
        let t: Vec<_> = v.iter().map(|i| (i.text.as_str(), i.menu_id.as_str())).collect();
        assert_eq!(t, vec![("aa", "bos-app:aa"), ("Blog", "bos-app:bb"), ("calendar", "bos-app:zz")]);
        assert!(v.iter().all(|i| i.enabled));
    }

    #[test]
    fn empty_list_shows_no_apps_installed() {
        let v = items(&[]);
        assert_eq!(v, vec![Item { menu_id: NO_APPS_ID.into(), text: NO_APPS_TEXT.into(), enabled: false, icon: None }]);
        assert_eq!(items(&[e("x", None, "removing")])[0].menu_id, NO_APPS_ID);
    }

    #[test]
    fn items_follow_install_and_remove() {
        let mut list = vec![e("cal", Some("Calendar"), "stopped")];
        assert_eq!(items(&list).len(), 1);
        list.push(e("blog", Some("Blog"), "stopped")); // install
        assert_eq!(items(&list).iter().map(|i| i.text.clone()).collect::<Vec<_>>(), vec!["Blog", "Calendar"]);
        list.retain(|a| a.id != "cal"); // remove
        assert_eq!(items(&list).iter().map(|i| i.text.clone()).collect::<Vec<_>>(), vec!["Blog"]);
        list.clear();
        assert_eq!(items(&list)[0].text, NO_APPS_TEXT);
    }

    #[test]
    fn menu_ids_round_trip() {
        assert_eq!(app_of_menu_id("bos-app:cal"), Some("cal"));
        assert_eq!(app_of_menu_id("bos-app:"), None);
        assert_eq!(app_of_menu_id("bos-open"), None);
        assert_eq!(app_of_menu_id(NO_APPS_ID), None);
    }

    #[derive(Default)]
    struct Fake {
        open: bool,
        calls: RefCell<Vec<String>>,
    }
    impl AppWindows for Fake {
        fn is_open(&self, _: &str) -> bool {
            self.open
        }
        fn focus(&self, id: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("focus {id}"));
            Ok(())
        }
        fn start(&self, id: &str) {
            self.calls.borrow_mut().push(format!("start {id}"));
        }
        fn open(&self, id: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("open {id}"));
            Ok(())
        }
    }

    #[test]
    fn click_opens_the_apps_own_window_and_never_the_desktop() {
        let f = Fake::default();
        open_or_focus(&f, "cal").unwrap();
        assert_eq!(*f.calls.borrow(), vec!["start cal", "open cal"]);
        // The trait has no desktop-window operation: the only windows a click touches are the app's own.
        assert!(f.calls.borrow().iter().all(|c| !c.contains("main")));
    }

    #[test]
    fn click_on_an_open_app_focuses_it_without_a_duplicate() {
        let f = Fake { open: true, ..Default::default() };
        open_or_focus(&f, "cal").unwrap();
        assert_eq!(*f.calls.borrow(), vec!["focus cal"]);
    }
}
