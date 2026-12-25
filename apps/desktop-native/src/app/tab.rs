//! Tab follows the visible window controls, page and footer. The pad's
//! directional groups stay independent, and a modal keeps its own cycle.
use super::*;

impl App {
    fn window_buttons(&self) -> Vec<Chrome> {
        let mut buttons = Vec::new();
        if self.window.is_some() {
            buttons.push(Chrome::Fullscreen);
        }
        buttons.push(Chrome::Exit);
        if self.window.is_some() {
            buttons.push(Chrome::Minimize);
            if !self.window_state.fullscreen {
                buttons.push(Chrome::ToggleMaximize);
            }
            buttons.push(Chrome::Close);
        }
        buttons
    }

    pub(super) fn confirm_shell(&mut self) -> Option<Task<Message>> {
        let key = self.focus.focused.as_deref()?;
        if !self.route.modal.is_empty() {
            return None;
        }
        match key {
            "library-search-close" => {
                Some(library_view::update(self, library_view::Msg::CloseSearch))
            }
            "footer:search" => Some(self.navigate(InputMode::Keyboard, "search")),
            "footer:shortcuts" => Some(self.navigate(InputMode::Keyboard, "app-menu")),
            "chrome:status" | "chrome:notifications" => {
                Some(self.navigate(InputMode::Keyboard, "notifications"))
            }
            "chrome:refresh" if !self.refreshing => Some(self.chrome(Chrome::Refresh)),
            _ if key.starts_with("chrome:") => {
                let action = self.window_buttons().into_iter().find(|c| c.key() == key)?;
                Some(self.chrome(action))
            }
            _ => None,
        }
    }

    pub(super) fn tab(&mut self, reverse: bool) -> Task<Message> {
        let detached = std::mem::take(&mut self.detached_search) && self.focus.focused.is_none();
        let (items, _) = self.items();
        let page = items.iter().any(|i| i.group.as_deref() == Some("nav"));
        let mut order = Vec::new();
        // The bar from its start to its end, the page, and the bar at the bottom.
        let first_tab = SECTIONS[0].focus_key();
        let buttons = self.window_buttons();
        for item in &items {
            if page && item.key == first_tab {
                order.push(Chrome::Notifications.key());
            }
            let nav = item.group.as_deref() == Some("nav");
            if page && !nav && order.last().is_some_and(|key| key.starts_with("nav:")) {
                order.extend(buttons.iter().map(|button| button.key()));
            }
            order.push(item.key.as_str());
            if item.key == library_view::SEARCH_ID && (self.route.search_expanded || detached) {
                order.push("library-search-close");
            }
        }
        if page {
            if order.last().is_some_and(|key| key.starts_with("nav:")) {
                order.extend(buttons.iter().map(|button| button.key()));
            }
            if !self.refreshing {
                order.push(Chrome::Refresh.key());
            }
            if self.refreshing || !self.status_line().is_empty() {
                order.push("chrome:status");
            }
            if self.route.on_shelf() {
                order.push("footer:search");
            }
            order.push("footer:shortcuts");
        }
        let count = order.len();
        if count == 0 {
            return Task::none();
        }
        let anchor = if detached {
            Some("library-search-close")
        } else {
            self.focus.focused.as_deref()
        };
        let current = order.iter().position(|key| Some(*key) == anchor);
        // As in the document traversal, leaving the last control clears
        // its highlight. Modal lists wrap directly and never release focus.
        if page && current.is_some_and(|j| if reverse { j == 0 } else { j + 1 == count }) {
            self.focus.focused = None;
            self.help.clear();
            self.focused_game = false;
            return Task::none();
        }
        let next = if reverse {
            (current.unwrap_or(0) + count - 1) % count
        } else {
            current.map_or(0, |i| (i + 1) % count)
        };
        let key = order[next];
        self.focus.focus(key);
        if key == library_view::SEARCH_ID {
            return library_view::open_search(self);
        }
        if key == "library-search-close" {
            // Blurring an empty search detaches its close button. Keep
            // the traversal position without highlighting a missing target.
            if self.route.query.is_empty() {
                self.route.search_expanded = false;
                self.focus.focused = None;
                self.detached_search = true;
            }
            return iced::widget::operation::focus("none");
        }
        if self.route.on_shelf() && self.route.query.is_empty() {
            self.route.search_expanded = false;
        }
        if key.starts_with("chrome:") || key.starts_with("footer:") {
            self.help.clear();
            self.focused_game = false;
            Task::none()
        } else {
            self.apply(Outcome::Nothing)
        }
    }
}

#[test]
fn settings_wraps_through_shortcuts_and_enabled_window_controls() {
    let mut app = App::default();
    let _ = app.update(Message::Open(Section::Settings));
    app.focus.focus("settings:cat:About");
    for key in [
        "chrome:refresh",
        "chrome:status",
        "footer:shortcuts",
        "body",
        "chrome:notifications",
        "nav:Settings",
    ] {
        let _ = app.update(Message::Navigate(InputMode::Keyboard, "tab"));
        assert_eq!(app.focus.focused.as_deref().unwrap_or("body"), key);
    }
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "reverse-tab"));
    assert_eq!(app.focus.focused.as_deref(), Some("chrome:notifications"));
    app.focus.focus("nav:Store");
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "tab"));
    assert_eq!(app.focus.focused.as_deref(), Some("chrome:exit"));
}
