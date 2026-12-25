//! Routes and Back: port of the routing half of `lib/state/navigation.ts` (`back`, `go`,
//! `openModal`, `closeModal`, `navigate`). Directional focus itself is `focus.rs`.
use crate::focus::Direction;
use crate::i18n::{self, Language};

/// The top navigation, in the web app's `navigationOrder`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Settings,
    Library,
    Downloads,
    Devices,
    Store,
}

pub const SECTIONS: [Section; 5] = [
    Section::Settings,
    Section::Library,
    Section::Downloads,
    Section::Devices,
    Section::Store,
];

impl Section {
    pub fn title(self, language: Language) -> String {
        match self {
            Section::Settings => i18n::t(language, "nav.settings"),
            Section::Library => i18n::t(language, "nav.library"),
            Section::Downloads => i18n::t(language, "nav.downloads"),
            Section::Devices => i18n::t(language, "nav.devices"),
            Section::Store => i18n::t(language, "nav.store"),
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Section::Settings => "settings",
            Section::Library => "library",
            Section::Downloads => "download",
            Section::Devices => "devices",
            Section::Store => "store",
        }
    }
    pub fn focus_key(self) -> String {
        format!("nav:{self:?}")
    }
    /// `nextSection`: LB and RB wrap around the nav.
    pub fn step(self, by: isize) -> Section {
        let at = SECTIONS.iter().position(|s| *s == self).unwrap_or_default();
        SECTIONS[(at as isize + by).rem_euclid(SECTIONS.len() as isize) as usize]
    }
}

/// The sound a route change plays (`feedback` and `cue` in the web app).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Confirm,
    Back,
    Page,
}

/// What the app does after the router took an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    Cue(Cue),
    /// Move focus inside the current screen (or dialog).
    Move(Direction),
    /// Activate the focused control.
    Confirm,
    /// The route changed back: put focus on this key (the control that opened a dialog).
    Restore(Option<String>, Cue),
    /// The screen answers this action itself (Settings categories, the game menu, ...).
    Screen(String),
}

/// Where the app is: section, drilled page and the open dialog (`s.section`, `s.selected`,
/// `s.modal` and their companions in `appState.ts`).
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub section: Section,
    /// The game page's key; `None` on the section itself.
    pub selected: Option<String>,
    /// The open dialog by its web name (`"notifications"`, `"shortcuts"`, ...); empty for none.
    pub modal: String,
    pub device_detail: Option<String>,
    pub search_expanded: bool,
    pub query: String,
    pub filters_open: bool,
    /// Settings opens on its home page when entered from the nav.
    pub settings_home: bool,
    /// An operation is running: a dialog other than Find devices stays open.
    pub busy: bool,
    pub(crate) focus_before: Option<String>,
}

impl Default for Route {
    fn default() -> Self {
        Self {
            section: Section::Library,
            selected: None,
            modal: String::new(),
            device_detail: None,
            search_expanded: false,
            query: String::new(),
            filters_open: false,
            settings_home: false,
            busy: false,
            focus_before: None,
        }
    }
}

impl Route {
    /// The shelf: the Library without a game's page.
    pub fn on_shelf(&self) -> bool {
        self.section == Section::Library && self.selected.is_none()
    }

    /// `go`: open a section. Blocked while a dialog is open.
    pub fn go(&mut self, section: Section) -> Outcome {
        if !self.modal.is_empty() {
            return Outcome::Nothing;
        }
        let changed = self.section != section;
        if section == Section::Settings {
            self.settings_home = true;
        }
        self.section = section;
        self.selected = None;
        self.filters_open = false;
        self.search_expanded = false;
        self.query.clear();
        if changed {
            Outcome::Cue(Cue::Page)
        } else {
            Outcome::Nothing
        }
    }

    /// `openModal`: `focused` is the control that opened it, focused again on close.
    pub fn open_modal(&mut self, name: &str, focused: Option<String>) -> Outcome {
        if self.modal.is_empty() {
            self.focus_before = focused;
        }
        self.modal = name.to_owned();
        Outcome::Cue(Cue::Confirm)
    }

    /// `closeModal`: a busy dialog stays, except Find devices, whose search Back cancels.
    pub fn close_modal(&mut self) -> Outcome {
        if self.busy && self.modal != "discover" {
            return Outcome::Nothing;
        }
        if self.modal == "discover" {
            self.busy = false;
        }
        self.modal.clear();
        Outcome::Restore(self.focus_before.take(), Cue::Back)
    }

    /// Whether Back leads anywhere: not at the Library's root.
    pub fn has_back(&self) -> bool {
        self.clone().back() != Outcome::Nothing
    }

    /// `back`: the innermost layer closes first; Back at the Library root does nothing.
    pub fn back(&mut self) -> Outcome {
        if !self.modal.is_empty() {
            return self.close_modal();
        }
        if self.filters_open {
            self.filters_open = false;
            return Outcome::Cue(Cue::Back);
        }
        if let Some(key) = self.device_detail.take() {
            return Outcome::Restore(Some(key), Cue::Back);
        }
        if self.selected.is_some() {
            self.selected = None;
            self.filters_open = false;
            return Outcome::Cue(Cue::Back);
        }
        if self.search_expanded {
            self.search_expanded = false;
            self.query.clear();
            return Outcome::Cue(Cue::Back);
        }
        if self.section != Section::Library {
            return self.go(Section::Library);
        }
        Outcome::Nothing
    }

    /// `navigate`: one navigation action from the pad or the keyboard. `focused` is the
    /// focused control, remembered when the action opens a dialog.
    pub fn navigate(&mut self, action: &str, focused: Option<String>) -> Outcome {
        if action == "back" {
            return self.back();
        }
        if action == "notifications" && self.modal == "notifications" {
            return self.close_modal();
        }
        if let Some(direction) = direction(action) {
            return Outcome::Move(direction);
        }
        if action == "confirm" {
            return Outcome::Confirm;
        }
        // A dialog confines the pad to moving and confirming inside it.
        if !self.modal.is_empty() {
            return Outcome::Nothing;
        }
        match action {
            "app-menu" => self.open_modal("shortcuts", focused),
            "notifications" => self.open_modal("notifications", focused),
            "previous-section" => self.go(self.section.step(-1)),
            "next-section" => self.go(self.section.step(1)),
            "filters" if self.on_shelf() => {
                self.filters_open = !self.filters_open;
                Outcome::Cue(if self.filters_open {
                    Cue::Confirm
                } else {
                    Cue::Back
                })
            }
            "search" | "filters" => Outcome::Nothing,
            other => Outcome::Screen(other.to_owned()),
        }
    }
}

/// A directional action's direction.
pub fn direction(action: &str) -> Option<Direction> {
    match action {
        "up" => Some(Direction::Up),
        "down" => Some(Direction::Down),
        "left" => Some(Direction::Left),
        "right" => Some(Direction::Right),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_closes_the_innermost_layer_first_and_is_silent_at_the_library_root() {
        let mut route = Route::default();
        assert_eq!(route.back(), Outcome::Nothing, "Library root");
        route.go(Section::Devices);
        route.device_detail = Some("device:a".into());
        route.open_modal("rename-device", Some("rename".into()));
        assert_eq!(
            route.back(),
            Outcome::Restore(Some("rename".into()), Cue::Back)
        );
        assert_eq!(
            route.back(),
            Outcome::Restore(Some("device:a".into()), Cue::Back),
            "the detail returns focus to its card"
        );
        assert_eq!(route.back(), Outcome::Cue(Cue::Page));
        assert_eq!(route.section, Section::Library);

        route.selected = Some("steam:620".into());
        route.filters_open = true;
        assert_eq!(route.back(), Outcome::Cue(Cue::Back));
        assert!(!route.filters_open && route.selected.is_some());
        assert_eq!(route.back(), Outcome::Cue(Cue::Back));
        assert_eq!(route.selected, None);
        route.search_expanded = true;
        route.query = "half".into();
        assert_eq!(route.back(), Outcome::Cue(Cue::Back));
        assert!(!route.search_expanded && route.query.is_empty());
    }

    #[test]
    fn a_busy_dialog_stays_except_find_devices() {
        let mut route = Route::default();
        route.open_modal("pair-host", None);
        route.busy = true;
        assert_eq!(route.back(), Outcome::Nothing);
        assert_eq!(route.modal, "pair-host");
        route.modal = "discover".into();
        assert_eq!(route.back(), Outcome::Restore(None, Cue::Back));
        assert!(!route.busy && route.modal.is_empty());
    }

    #[test]
    fn go_resets_the_page_plays_the_page_cue_only_on_a_change_and_waits_for_dialogs() {
        let mut route = Route {
            selected: Some("g".into()),
            query: "q".into(),
            search_expanded: true,
            filters_open: true,
            ..Route::default()
        };
        assert_eq!(route.go(Section::Library), Outcome::Nothing);
        assert_eq!(
            (
                route.selected.clone(),
                route.query.as_str(),
                route.filters_open
            ),
            (None, "", false)
        );
        assert_eq!(route.go(Section::Settings), Outcome::Cue(Cue::Page));
        assert!(route.settings_home);
        route.open_modal("shortcuts", None);
        assert_eq!(route.go(Section::Devices), Outcome::Nothing);
        assert_eq!(route.section, Section::Settings);
    }

    #[test]
    fn shoulder_buttons_wrap_and_a_dialog_confines_the_pad() {
        let mut route = Route::default();
        route.navigate("previous-section", None);
        assert_eq!(route.section, Section::Settings);
        route.navigate("previous-section", None);
        assert_eq!(route.section, Section::Store);
        route.navigate("next-section", None);
        assert_eq!(route.section, Section::Settings);

        assert_eq!(
            route.navigate("app-menu", Some("nav:Settings".into())),
            Outcome::Cue(Cue::Confirm)
        );
        assert_eq!(route.modal, "shortcuts");
        assert_eq!(route.navigate("next-section", None), Outcome::Nothing);
        assert_eq!(route.navigate("notifications", None), Outcome::Nothing);
        assert_eq!(route.navigate("down", None), Outcome::Move(Direction::Down));
        assert_eq!(route.navigate("confirm", None), Outcome::Confirm);
        assert_eq!(
            route.navigate("back", None),
            Outcome::Restore(Some("nav:Settings".into()), Cue::Back)
        );
    }

    #[test]
    fn the_notifications_button_toggles_its_dialog() {
        let mut route = Route::default();
        route.navigate("notifications", None);
        assert_eq!(route.modal, "notifications");
        route.navigate("notifications", None);
        assert!(route.modal.is_empty());
    }

    #[test]
    fn x_toggles_filters_only_on_the_shelf_and_screens_get_the_rest() {
        let mut route = Route::default();
        route.navigate("filters", None);
        assert!(route.filters_open);
        route.navigate("filters", None);
        assert!(!route.filters_open);
        route.go(Section::Downloads);
        assert_eq!(route.navigate("filters", None), Outcome::Nothing);
        assert!(!route.filters_open);
        assert_eq!(
            route.navigate("next-settings", None),
            Outcome::Screen("next-settings".into())
        );
        assert_eq!(route.navigate("menu", None), Outcome::Screen("menu".into()));
    }
}
