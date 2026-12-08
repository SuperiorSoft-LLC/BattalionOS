// SPDX-License-Identifier: MPL-2.0
//! OS-WINMODE-1: window presentations (docs/apps/windows.md). A window keeps its kind (where it lives) and has a presentation
//! (how the OS draws it): `window`, `modal`, `sheet`, `fullscreen` or `overlay`. The developer decides (owner, 12-08): the
//! `bos.window` call, else the manifest's `ui.window.presentation`, else `window`. The OS never picks a mode by device type; it
//! refuses only a mode the device cannot draw, and says why (win_calls). The OS knows no app; it reads only these.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Presentation {
    /// Today's movable, resizable window.
    #[default]
    Window,
    /// Centered, dims and blocks its parent (or the desktop), traps focus, closes with Esc or Back.
    Modal,
    /// Slides in from an edge; blocks its parent (or the desktop); closes with Esc or Back.
    Sheet,
    /// The whole work area.
    Fullscreen,
    /// Floats above everything without blocking or taking focus.
    Overlay,
}

pub const ALL: [Presentation; 5] = [Presentation::Window, Presentation::Modal, Presentation::Sheet, Presentation::Fullscreen, Presentation::Overlay];

impl Presentation {
    pub fn parse(s: &str) -> Option<Presentation> {
        ALL.into_iter().find(|p| p.name() == s)
    }
    pub fn name(self) -> &'static str {
        match self {
            Presentation::Window => "window",
            Presentation::Modal => "modal",
            Presentation::Sheet => "sheet",
            Presentation::Fullscreen => "fullscreen",
            Presentation::Overlay => "overlay",
        }
    }
    /// Esc / Back closes the window (the page's unhandled Back and the shell's both follow this).
    pub fn back_closes(self) -> bool {
        matches!(self, Presentation::Modal | Presentation::Sheet)
    }
    /// It blocks its parent window (or the desktop) under a backdrop and traps focus.
    pub fn blocks(self) -> bool {
        matches!(self, Presentation::Modal | Presentation::Sheet)
    }
}

/// The edge a `sheet` slides in from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SheetEdge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

/// What an app allows (`ui.window.presentations`; empty = `["window"]`, every app before OS-WINMODE-1) and prefers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppPresentations {
    pub allowed: Vec<Presentation>,
    pub preferred: Option<Presentation>,
}

impl AppPresentations {
    pub fn allows(&self, p: Presentation) -> bool {
        if self.allowed.is_empty() {
            p == Presentation::Window
        } else {
            self.allowed.contains(&p)
        }
    }
    /// What a window of this app may switch to (its list, in the canonical order; `window` alone when it lists nothing).
    pub fn available(&self) -> Vec<Presentation> {
        ALL.into_iter().filter(|p| self.allows(*p)).collect()
    }
}

/// The presentation a window gets: `requested` (the app's `os_win_open` / `os_win_set`, or the person's menu), which must be in the
/// app's list or it is refused by name; else the app's preferred one (`ui.window.presentation`); else `window`. No device type
/// changes this (whether the device can draw it at all is checked by the caller, with the reason).
pub fn resolve(app: &AppPresentations, requested: Option<Presentation>) -> Result<Presentation, String> {
    match requested {
        Some(p) if !app.allows(p) => Err(format!("the app's ui.window.presentations does not list '{}'", p.name())),
        Some(p) => Ok(p),
        None => Ok(app.preferred.filter(|p| app.allows(*p)).unwrap_or(Presentation::Window)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Presentation::*;

    fn app(allowed: &[Presentation], preferred: Option<Presentation>) -> AppPresentations {
        AppPresentations { allowed: allowed.to_vec(), preferred }
    }

    #[test]
    fn an_app_that_declares_nothing_stays_a_window() {
        let legacy = AppPresentations::default();
        assert_eq!(resolve(&legacy, None).unwrap(), Window);
        assert!(resolve(&legacy, Some(Modal)).unwrap_err().contains("does not list 'modal'"));
        assert_eq!(legacy.available(), vec![Window]);
    }

    #[test]
    fn the_developer_decides_and_nothing_set_is_a_window() {
        assert_eq!(resolve(&app(&ALL, None), None).unwrap(), Window, "nothing preferred: window, never a device default");
        assert_eq!(resolve(&app(&ALL, Some(Overlay)), None).unwrap(), Overlay);
        assert_eq!(resolve(&app(&ALL, Some(Overlay)), Some(Sheet)).unwrap(), Sheet, "the call wins over the manifest");
        assert_eq!(resolve(&app(&[Modal, Sheet], None), None).unwrap(), Window, "a list without a preference opens a window");
    }

    #[test]
    fn a_request_outside_the_apps_list_is_refused() {
        let a = app(&[Window, Sheet], None);
        assert_eq!(resolve(&a, Some(Sheet)).unwrap(), Sheet);
        assert!(resolve(&a, Some(Modal)).unwrap_err().contains("does not list 'modal'"));
        assert_eq!(a.available(), vec![Window, Sheet]);
    }

    #[test]
    fn wire_names_and_back() {
        for p in ALL {
            assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!(p.name()));
            assert_eq!(Presentation::parse(p.name()), Some(p));
        }
        assert!(Modal.back_closes() && Sheet.back_closes() && !Window.back_closes() && !Fullscreen.back_closes() && !Overlay.back_closes());
        assert_eq!(serde_json::to_value(SheetEdge::Left).unwrap(), serde_json::json!("left"));
    }
}
