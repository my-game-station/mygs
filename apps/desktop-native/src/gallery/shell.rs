//! The window around the screens: title bar, tabs, footer, start and failure.
use super::settings_pages::stores;
use super::*;
use crate::app::Section;
use crate::shell::chrome::{Chrome, WindowState};

pub const SCENES: &[Scene] = &[
    Scene("shell/start", "a", |_| {}),
    Scene("shell/start-failed", "", |r| {
        r.send(Message::Bootstrapped(Err(json!({"message": "No answer"}))));
    }),
    Scene("shell/tab-focus", "ah", |r| {
        r.shelf(5);
        r.focus(&Section::Library.focus_key());
    }),
    Scene("shell/tab-focus-other", "h", |r| {
        r.shelf(5);
        r.focus(&Section::Devices.focus_key());
    }),
    Scene("shell/keyboard-hints", "as", |r| {
        r.shelf(5);
        r.send(Message::Input(InputMode::Keyboard));
    }),
    Scene("shell/mouse-hints", "a", |r| {
        r.shelf(5);
        r.send(Message::Input(InputMode::Mouse));
    }),
    Scene("shell/playstation-hints", "a", |r| {
        r.shelf(5);
        r.app.family = "playstation".into();
    }),
    Scene("shell/bell-count", "as", |r| {
        r.shelf(5);
        r.app.needs_you = 3;
        r.app.downloads_active = 2;
    }),
    Scene("shell/bell-focus", "", |r| {
        r.shelf(5);
        r.open("local:g00");
        r.app.focus.focus(Chrome::Notifications.key());
    }),
    Scene("shell/refreshing", "a", |r| {
        r.shelf(5);
        r.send(Message::Refreshed(
            0,
            Ok(json!({"settings": r.app.settings, "profiles": [],
            "localAvailable": true, "localHostName": HOST})),
        ));
    }),
    Scene("shell/refresh-failed", "a", |r| {
        r.shelf(5);
        r.send(Message::Refreshed(0, Err(json!({}))));
    }),
    Scene("shell/host-went-offline", "", |r| {
        r.shelf(5);
        r.read("den", false, vec![]);
    }),
    Scene("shell/window-buttons", "s", |r| {
        r.shelf(5);
        r.app.window = Some(iced::window::Id::unique());
    }),
    Scene("shell/maximized", "", |r| {
        r.shelf(5);
        r.app.window = Some(iced::window::Id::unique());
        r.app.window_state = WindowState {
            maximized: true,
            fullscreen: false,
        };
    }),
    Scene("shell/fullscreen", "", |r| {
        r.shelf(5);
        r.app.window = Some(iced::window::Id::unique());
        r.app.window_state = WindowState {
            maximized: false,
            fullscreen: true,
        };
    }),
    Scene("shell/close-hover", "h", |r| {
        r.shelf(5);
        r.app.window = Some(iced::window::Id::unique());
        r.app.focus.focus(Chrome::Close.key());
    }),
    Scene("shell/accounts-none", "as", |r| stores(r, "out")),
    Scene("shell/accounts-two", "as", |r| stores(r, "two")),
    Scene("shell/accounts-three", "as", |r| stores(r, "mixed")),
    Scene("shell/accounts-three-open", "as", |r| {
        stores(r, "mixed");
        r.focus("accounts:card:epic");
    }),
    Scene("shell/accounts-four-open", "as", |r| {
        stores(r, "all");
        r.focus("accounts:card:steam");
    }),
    Scene("shell/accounts-list", "as", |r| {
        stores(r, "out");
        r.focus("accounts:add");
        r.pad("confirm");
    }),
    Scene("shell/accounts-expired-menu", "a", |r| {
        stores(r, "mixed");
        r.focus("accounts:card:epic");
        r.pad("confirm");
    }),
    Scene("shell/bell-hover", "h", |r| {
        r.shelf(5);
        r.app.focus.focus(Chrome::Notifications.key());
    }),
];
