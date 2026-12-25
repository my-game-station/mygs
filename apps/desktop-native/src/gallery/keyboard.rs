//! The on-screen keyboard over a field, and the command palette with and without it.
use super::*;
use crate::palette;

pub const SCENES: &[Scene] = &[
    Scene("keyboard/search", "*", |r| {
        r.shelf(20);
        r.focus(library::SEARCH_ID);
        r.pad("confirm");
        assert!(r.app.typing.is_some());
    }),
    Scene("keyboard/last-key", "a", |r| {
        r.shelf(20);
        r.focus(library::SEARCH_ID);
        r.pad("confirm");
        r.pads(&["down"; 5]);
        r.pads(&["right"; 12]);
    }),
    Scene("keyboard/shift", "", |r| {
        r.shelf(20);
        r.focus(library::SEARCH_ID);
        r.pad("confirm");
        r.send(Message::Osk(crate::osk::Key::Shift));
    }),
    Scene("keyboard/symbols", "", |r| {
        r.shelf(20);
        r.focus(library::SEARCH_ID);
        r.pad("confirm");
        r.send(Message::Osk(crate::osk::Key::Symbols));
    }),
    Scene("keyboard/password", "a", |r| {
        super::settings_pages::information(r, Value::Null);
        super::settings_pages::press(r, "settings:page:src:on:steamgriddb");
        r.pad("confirm");
        assert!(r.app.typing.is_some());
        for letter in "made-up".chars() {
            r.send(Message::Osk(crate::osk::Key::Char(letter)));
        }
    }),
    Scene("keyboard/question", "s", |r| {
        super::dialogs_over::items(r);
        r.focus("dialog:item:0");
        r.pad("confirm");
        assert!(r.app.typing.is_some());
    }),
    Scene("keyboard/device-name", "s", |r| {
        use crate::views::devices::Msg;
        super::devices_page::group(r);
        r.send(Message::Devices(Msg::Press("devices:rename".into())));
        r.pad("confirm");
    }),
    Scene("keyboard/palette", "*z", |r| {
        r.shelf(20);
        r.send(Message::Navigate(InputMode::Keyboard, "palette"));
        assert!(r.app.palette.is_some());
    }),
    Scene("keyboard/palette-pad", "as", |r| {
        r.shelf(20);
        r.pad("palette");
    }),
    Scene("keyboard/palette-pad-keys", "", |r| {
        r.shelf(20);
        r.pad("palette");
        r.pads(&["down"; 9]);
    }),
    Scene("keyboard/palette-found", "as", |r| {
        r.shelf(20);
        // The palette asks for the pages itself when it opens, and `serve_all` answers only its own.
        prefs::serve_all(&mut r.app);
        r.send(Message::Navigate(InputMode::Keyboard, "palette"));
        let query = if r.arabic { "الصوت" } else { "sound" };
        r.send(Message::Palette(palette::Msg::Query(query.into())));
        assert!(palette::results(&r.app).len() > 1);
    }),
    Scene("keyboard/palette-nothing", "", |r| {
        r.shelf(20);
        r.send(Message::Navigate(InputMode::Keyboard, "palette"));
        r.send(Message::Palette(palette::Msg::Query("zzzz".into())));
    }),
];
