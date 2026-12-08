// SPDX-License-Identifier: MPL-2.0
//! OS-WINMODE-1: window presentations (docs/apps/windows.md). A window keeps its kind (where it lives) and has a presentation
//! (how the OS draws it): `window`, `modal`, `sheet`, `fullscreen` or `overlay`. One pure rule decides which one a window gets:
//! the app's `ui.window.presentations` / `presentation` and the device's form factor. The OS knows no app; it reads only these.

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

/// The device's form factor. The build gives it; os.json `windows.formFactor` overrides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FormFactor {
    #[default]
    Desktop,
    Phone,
    Tv,
}

impl FormFactor {
    pub fn parse(s: &str) -> Option<FormFactor> {
        match s {
            "desktop" => Some(FormFactor::Desktop),
            "phone" => Some(FormFactor::Phone),
            "tv" => Some(FormFactor::Tv),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            FormFactor::Desktop => "desktop",
            FormFactor::Phone => "phone",
            FormFactor::Tv => "tv",
        }
    }
    /// The device policy: the presentations this form factor shows, in its default order (the first one it shows a window in when
    /// the app has no preference it allows).
    pub fn order(self) -> &'static [Presentation] {
        use Presentation::*;
        match self {
            FormFactor::Desktop => &[Window, Modal, Sheet, Overlay, Fullscreen],
            FormFactor::Phone => &[Fullscreen, Sheet, Modal, Overlay],
            FormFactor::Tv => &[Fullscreen, Modal, Overlay],
        }
    }
    pub fn allows(self, p: Presentation) -> bool {
        self.order().contains(&p)
    }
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
    /// What a window of this app may switch to on `form`, in the device's order (`window` alone when nothing matches).
    pub fn available(&self, form: FormFactor) -> Vec<Presentation> {
        let v: Vec<Presentation> = form.order().iter().copied().filter(|p| self.allows(*p)).collect();
        if v.is_empty() {
            vec![Presentation::Window]
        } else {
            v
        }
    }
}

/// The presentation a window gets. `requested` (an app's `os_win_open` / `os_win_set`, or the person's menu) must be allowed by the
/// app and the device, or it is refused by name. Without one: the app's preferred one if the device shows it, else the first of the
/// device's order the app allows, else `window` (an app that allows nothing this device shows keeps its own way).
pub fn resolve(form: FormFactor, app: &AppPresentations, requested: Option<Presentation>) -> Result<Presentation, String> {
    if let Some(p) = requested {
        if !app.allows(p) {
            return Err(format!("the app's ui.window.presentations does not list '{}'", p.name()));
        }
        if !form.allows(p) {
            return Err(format!("a {} does not show '{}'", form.name(), p.name()));
        }
        return Ok(p);
    }
    if let Some(p) = app.preferred.filter(|p| app.allows(*p) && form.allows(*p)) {
        return Ok(p);
    }
    Ok(form.order().iter().copied().find(|p| app.allows(*p)).unwrap_or(Presentation::Window))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Presentation::*;

    fn app(allowed: &[Presentation], preferred: Option<Presentation>) -> AppPresentations {
        AppPresentations { allowed: allowed.to_vec(), preferred }
    }

    #[test]
    fn an_app_that_declares_nothing_stays_a_window_everywhere() {
        let legacy = AppPresentations::default();
        for form in [FormFactor::Desktop, FormFactor::Phone, FormFactor::Tv] {
            assert_eq!(resolve(form, &legacy, None).unwrap(), Window, "{form:?}");
            assert!(resolve(form, &legacy, Some(Modal)).unwrap_err().contains("does not list 'modal'"));
        }
        assert_eq!(legacy.available(FormFactor::Tv), vec![Window]);
    }

    #[test]
    fn the_device_picks_the_default_when_the_app_has_no_preference() {
        let all = app(&ALL, None);
        assert_eq!(resolve(FormFactor::Desktop, &all, None).unwrap(), Window);
        assert_eq!(resolve(FormFactor::Phone, &all, None).unwrap(), Fullscreen);
        assert_eq!(resolve(FormFactor::Tv, &all, None).unwrap(), Fullscreen);
        let no_full = app(&[Window, Modal, Sheet], None);
        assert_eq!(resolve(FormFactor::Tv, &no_full, None).unwrap(), Modal);
        assert_eq!(resolve(FormFactor::Phone, &no_full, None).unwrap(), Sheet);
    }

    #[test]
    fn the_preference_wins_only_where_the_device_shows_it() {
        let a = app(&ALL, Some(Window));
        assert_eq!(resolve(FormFactor::Desktop, &a, None).unwrap(), Window);
        assert_eq!(resolve(FormFactor::Tv, &a, None).unwrap(), Fullscreen, "a tv shows no window");
        assert_eq!(resolve(FormFactor::Desktop, &app(&ALL, Some(Overlay)), None).unwrap(), Overlay);
    }

    #[test]
    fn a_request_is_refused_by_the_app_or_the_device() {
        let a = app(&[Window, Sheet], None);
        assert_eq!(resolve(FormFactor::Desktop, &a, Some(Sheet)).unwrap(), Sheet);
        assert!(resolve(FormFactor::Desktop, &a, Some(Modal)).unwrap_err().contains("does not list 'modal'"));
        assert!(resolve(FormFactor::Tv, &app(&ALL, None), Some(Window)).unwrap_err().contains("a tv does not show 'window'"));
        assert_eq!(app(&ALL, None).available(FormFactor::Tv), vec![Fullscreen, Modal, Overlay]);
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
