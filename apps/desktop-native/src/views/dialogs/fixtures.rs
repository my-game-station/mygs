//! States of the app that other tests open a list or a text box in, and the side sheets.
use crate::app::{App, Message};
use crate::input::InputMode;
use crate::state::game_panel::controller::Screen;
use crate::state::stores::Then;
use crate::test_support::pixels;
use crate::tokens;
use crate::views::settings::accounts;
use crate::views::{game, library};
use serde_json::json;
use std::time::Duration;

pub(crate) fn app() -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"language": "en", "view": "grid", "favorites": [], "hidden": [],
                     "reducedMotion": true},
        "profiles": [{"id": "den", "name": "Den"}],
        "localAvailable": true,
    }))));
    let games = json!([{"id": "hades", "title": "Hades", "source": "local", "installed": true}]);
    let _ = app.update(Message::Library(library::Msg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": games})),
    )));
    app.input.mode = InputMode::Controller;
    app
}

pub(crate) fn game_page() -> App {
    let mut app = app();
    let _ = app.update(Message::Library(library::Msg::Open("local:hades".into())));
    app
}

pub(crate) fn layout(screen: Screen, focus: &str) -> App {
    let mut app = game_page();
    let _ = game::open_panel(&mut app);
    let panel = app.panel.as_mut().unwrap();
    let _ = panel.family(0);
    panel.editor.as_mut().unwrap().screen = screen;
    app.focus.focus(format!("panel:editor:{focus}"));
    app
}

pub(crate) fn sign_in() -> App {
    let mut app = accounts::tests::app();
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.route.modal, accounts::SIGN_IN);
    let step = Then::Step("test".into(), app.accounts.stores.revision());
    let password = json!({"step": "password", "username": "owner"});
    accounts::tests::reply(&mut app, step, password);
    app
}

#[test]
fn the_side_sheets_can_be_read() {
    fn variants() -> App {
        let mut app = game_page();
        app.game.variants_open = true;
        app
    }
    fn panel() -> App {
        let mut app = game_page();
        let _ = game::open_panel(&mut app);
        app
    }
    type Sheet = (&'static str, f32, fn() -> App);
    let sheets: [Sheet; 2] = [
        ("variants", game::VARIANTS_WIDTH, variants),
        ("panel", tokens::GAME_PANEL_WIDTH, panel),
    ];
    for (name, width, open) in sheets {
        let app = open();
        let (size, bytes) = pixels(&app, Duration::from_secs(6), None);
        // The title, at the start of the sheet.
        let x = app.window_size.width - tokens::SPACE_3 - width + tokens::SPACE_5;
        let y = tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_8;
        let title = (y as usize..y as usize + 40)
            .flat_map(|y| (x as usize..x as usize + 100).map(move |x| (x, y)));
        let mut light: Vec<f32> = title
            .map(|(x, y)| {
                let at = (y * size.width as usize + x) * 4;
                let [r, g, b] = [0, 1, 2].map(|c| bytes[at + c]);
                let ink = tokens::swatch(&format!("#{r:02x}{g:02x}{b:02x}"));
                ink.unwrap().relative_luminance() + 0.05
            })
            .collect();
        light.sort_by(f32::total_cmp);
        let ground = light[light.len() / 2];
        let contrast = (ground / light[0]).max(light[light.len() - 1] / ground);
        assert!(contrast >= 4.5, "{name}: {contrast}");
    }
}
