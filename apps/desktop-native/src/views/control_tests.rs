//! What a controller does with every dropdown and every text box, and that focus stays in sight.
use super::control_shots::{BOXES, LISTS, focus, pad, panel};
use crate::app::{App, Message};
use crate::input::InputMode;
use crate::osk::Key;
use crate::state::game_panel::controller::Screen;
use crate::state::game_panel::{PanelThen, Tab};
use crate::tokens;
use crate::views::dialogs::fixtures::layout as controller;
use crate::views::game;
use iced::advanced::widget::{Id, Operation, Tree, operation};
use iced::advanced::{Layout, layout, renderer::Headless};
use iced::{Rectangle, Renderer, Size, Vector};
use serde_json::{Value, json};

fn focused(app: &App) -> &str {
    app.focus.focused.as_deref().unwrap_or_default()
}
fn text(app: &App, key: &str) -> Option<String> {
    crate::osk::field(app, key).map(|field| field.value)
}

#[test]
fn a_pad_types_in_every_text_box_and_b_keeps_what_was_typed() {
    for (name, open, key, lines) in BOXES {
        let mut app = open();
        let (items, _) = app.items();
        assert!(items.iter().any(|i| i.key == key), "{name}: out of reach");
        focus(&mut app, key);
        let before = text(&app, key).unwrap_or_else(|| panic!("{name}: no keyboard for it"));
        pad(&mut app, "confirm");
        let typing = app.typing.clone().unwrap_or_else(|| panic!("{name}: A"));
        assert_eq!((&*typing.key, typing.osk.lines), (key, lines), "{name}");
        let mut typed = before + "7";
        let _ = app.update(Message::Osk(Key::Char('7')));
        if lines {
            typed += "\n8";
            let _ = app.update(Message::Osk(Key::Line));
            let _ = app.update(Message::Osk(Key::Char('8')));
        }
        let modal = app.route.modal.clone();
        pad(&mut app, "back");
        assert!(app.typing.is_none(), "{name}: B closes the keyboard");
        assert_eq!(app.route.modal, modal, "{name}: and only that");
        assert_eq!(text(&app, key), Some(typed), "{name}");
        // Neither the field nor the keyboard holds the pad.
        for way in ["up", "down"] {
            focus(&mut app, key);
            pad(&mut app, way);
            if focused(&app) != key {
                break;
            }
        }
        assert_ne!(focused(&app), key, "{name}: stuck");
    }
}

#[test]
fn done_leaves_several_lines_open_and_sends_one_as_enter_does() {
    for (name, open, key, lines) in BOXES {
        if !name.starts_with("source-") {
            continue;
        }
        let mut app = open();
        focus(&mut app, key);
        pad(&mut app, "confirm");
        let _ = app.update(Message::Osk(Key::Char('7')));
        let _ = app.update(Message::Osk(Key::Done));
        assert!(app.typing.is_none(), "{name}");
        assert_eq!(
            app.input.mode,
            InputMode::Controller,
            "{name}: still the pad"
        );
        let field = &app.panel.as_ref().unwrap().field;
        assert_eq!(field.is_some(), lines, "{name}");
    }
}

#[test]
fn a_box_that_goes_takes_the_keyboard_along() {
    let (_, open, key, _) = BOXES[0];
    let mut app = open();
    focus(&mut app, key);
    pad(&mut app, "confirm");
    app.panel.as_mut().unwrap().field = None;
    focus(&mut app, "panel:source:a");
    pad(&mut app, "confirm");
    assert!(app.typing.is_none(), "the pad is not held by hidden keys");
    assert!(app.panel.as_ref().unwrap().field.is_some());
}

#[test]
fn left_and_right_move_between_the_two_buttons_of_a_window() {
    let (_, open, key, _) = BOXES[0];
    let mut field = open();
    focus(&mut field, key);
    pad(&mut field, "down");
    let mut import = panel(Tab::Maintenance, json!([]));
    import.panel.as_mut().unwrap().copy = Some(Default::default());
    let copy = import.panel.as_mut().unwrap().copy.as_mut().unwrap();
    copy.source = "/games/hades".into();
    focus(&mut import, "panel:copy:location");
    pad(&mut import, "down");
    for (mut app, action, cancel) in [
        (field, "panel:field:save", "panel:field:cancel"),
        (import, "panel:copy:submit", "panel:copy:cancel"),
    ] {
        focus(&mut app, action);
        pad(&mut app, "left");
        assert_eq!(focused(&app), cancel);
        pad(&mut app, "right");
        assert_eq!(focused(&app), action);
        pad(&mut app, "down");
        assert_eq!(focused(&app), action, "they are the last row");
    }
}

/// Whether the control `key` lies fully inside every scroll area around it, in a window that
/// lives on between two looks.
struct Window(Tree, Renderer);

impl Window {
    fn new() -> Self {
        let size = iced::Pixels(tokens::TYPE_16);
        let renderer = <Renderer as Headless>::new(tokens::FONT, size, Some("tiny-skia"));
        let renderer = iced::futures::executor::block_on(renderer).unwrap();
        Self(Tree::empty(), renderer)
    }
    fn shows(&mut self, app: &App, key: &str) -> Option<bool> {
        struct Look {
            key: Id,
            next: Option<(Rectangle, Vector)>,
            areas: Vec<(Rectangle, Vector)>,
            seen: Option<bool>,
        }
        impl Operation for Look {
            fn traverse(&mut self, visit: &mut dyn FnMut(&mut dyn Operation)) {
                let area = self.next.take();
                let count = self.areas.len();
                self.areas.extend(area);
                visit(self);
                self.areas.truncate(count);
            }
            fn scrollable(
                &mut self,
                _: Option<&Id>,
                bounds: Rectangle,
                _: Rectangle,
                offset: Vector,
                _: &mut dyn operation::Scrollable,
            ) {
                self.next = Some((bounds, offset));
            }
            fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
                if id != Some(&self.key) {
                    return;
                }
                let mut row = bounds;
                let inside = self.areas.iter().rev().all(|(area, offset)| {
                    row.y -= offset.y;
                    // iced scrolls by whole pixels.
                    row.y >= area.y - 0.5 && row.y + row.height <= area.y + area.height + 0.5
                });
                self.seen = Some(inside && !self.areas.is_empty());
            }
        }
        let Self(tree, renderer) = self;
        let mut view = app.view();
        tree.diff(&view);
        let widget = view.as_widget_mut();
        let limits = layout::Limits::new(Size::ZERO, app.window_size);
        let node = widget.layout(tree, renderer, &limits);
        let mut look = Look {
            key: Id::from(key.to_owned()),
            next: None,
            areas: vec![],
            seen: None,
        };
        widget.operate(tree, Layout::new(&node), renderer, &mut look);
        look.seen
    }
}

#[test]
fn the_focused_option_of_every_dropdown_is_in_sight_from_the_start() {
    for (name, open, row, prefix) in LISTS {
        let mut app = open();
        focus(&mut app, row);
        let mut window = Window::new();
        let _ = window.shows(&app, row);
        pad(&mut app, "confirm");
        // The first look places the list, the second one finds it there.
        let _ = window.shows(&app, row);
        let count = (0..)
            .take_while(|i| window.shows(&app, &format!("{prefix}{i}")).is_some())
            .count();
        assert!(count > 1, "{name}: {count} options");
        // The device's list keeps its own place; the others are app focus.
        let own = !focused(&app).starts_with(prefix);
        let mut at = match own {
            true => 9,
            false => focused(&app)[prefix.len()..].parse().unwrap(),
        };
        let ways = [("down", count + 1), ("up", count + 1)];
        for (way, times) in ways {
            for _ in 0..times {
                let key = format!("{prefix}{at}");
                assert!(own || focused(&app) == key, "{name}: {}", focused(&app));
                assert_eq!(window.shows(&app, &key), Some(true), "{name}: {key}");
                pad(&mut app, way);
                at = match way {
                    "down" => (at + 1).min(count - 1),
                    _ => at.saturating_sub(1),
                };
            }
        }
        // Left and Right are no way through a list.
        pad(&mut app, "right");
        assert_eq!(
            window.shows(&app, &format!("{prefix}0")),
            Some(true),
            "{name}"
        );
        // Back closes it on its row.
        pad(&mut app, "back");
        assert_eq!(focused(&app), row, "{name}");
        assert_eq!(window.shows(&app, &format!("{prefix}0")), None, "{name}");
    }
}

#[test]
fn a_list_opened_with_the_mouse_starts_at_what_is_chosen() {
    for (name, open, row, prefix) in LISTS {
        if !matches!(name, "panel-source" | "device-stream" | "download-to") {
            continue;
        }
        let mut app = open();
        focus(&mut app, row);
        pad(&mut app, "confirm");
        app.input.mode = InputMode::Mouse;
        let key = format!("{prefix}9");
        let mut window = Window::new();
        assert_eq!(window.shows(&app, &key), Some(true), "{name}");
        // The pad walks away and the mouse is nudged: the list stays.
        app.input.mode = InputMode::Controller;
        for _ in 0..12 {
            pad(&mut app, "up");
            let _ = window.shows(&app, &key);
        }
        let first = format!("{prefix}0");
        assert_eq!(window.shows(&app, &first), Some(true), "{name}");
        app.input.mode = InputMode::Mouse;
        assert_eq!(window.shows(&app, &first), Some(true), "{name}: it jumped");
    }
}

/// Walks down from `first` and back up: every stop is in sight.
fn walk(name: &str, app: &mut App, first: &str, last: &str) {
    let mut window = Window::new();
    focus(app, first);
    for (way, end) in [("down", last), ("up", first)] {
        for _ in 0..40 {
            assert_eq!(
                window.shows(app, focused(app)),
                Some(true),
                "{name}: {}",
                focused(app)
            );
            if focused(app) == end {
                break;
            }
            pad(app, way);
        }
        assert_eq!(focused(app), end, "{name}");
    }
}

#[test]
fn a_long_list_in_the_game_panel_follows_focus() {
    let options = |n: usize| -> Vec<Value> {
        let option = |i| json!({"value": i, "label": format!("Option {i}")});
        (0..n).map(option).collect()
    };
    let row = |i| {
        json!({"id": format!("r{i}"), "label": format!("Row {i}"), "kind": "switch",
        "value": true})
    };
    let rows: Vec<_> = (0..20).map(row).collect();
    let mut app = panel(Tab::Source, json!(rows));
    walk("rows", &mut app, "panel:source:r0", "panel:source:r19");

    let pick = json!({"id": "a", "label": "Folders", "kind": "multi", "value": [],
        "options": options(16)});
    let mut app = panel(Tab::Source, json!([pick]));
    focus(&mut app, "panel:source:a");
    pad(&mut app, "confirm");
    let last = "panel:field:option:15";
    walk("ticks", &mut app, "panel:field:option:0", last);

    let mut app = controller(Screen::Main, "saved");
    let keys = crate::views::window::keys(&app);
    let last = keys.last().unwrap().clone();
    walk("controls", &mut app, "panel:editor:saved", &last);
    // Back from a control far down lands on it, in sight.
    focus(&mut app, &last);
    pad(&mut app, "confirm");
    pad(&mut app, "back");
    assert_eq!(focused(&app), last);
    assert_eq!(Window::new().shows(&app, &last), Some(true));
}

#[test]
fn the_results_of_add_game_follow_focus() {
    let (_, open, key, _) = BOXES[11];
    let mut app = open();
    let result = |i| json!({"id": format!("{i}"), "source": "a", "name": format!("Game {i}")});
    let results: Vec<_> = (0..12).map(result).collect();
    app.library.add.found(&json!({"results": results}));
    focus(&mut app, key);
    pad(&mut app, "down");
    walk("results", &mut app, "result-0", "result-11");
}

#[test]
fn the_list_of_actions_opens_at_the_one_the_control_has() {
    let mut app = controller(Screen::Binding, "does");
    pad(&mut app, "confirm");
    let first = focused(&app).to_owned();
    // Another action, then the list again.
    for _ in 0..12 {
        pad(&mut app, "down");
    }
    let chosen = focused(&app).to_owned();
    assert_ne!(chosen, first);
    pad(&mut app, "confirm");
    assert_eq!(focused(&app), "panel:editor:does");
    // The host answers with the layout it was sent.
    let sent = game::GAME_CALLS.with_borrow_mut(std::mem::take);
    let save = sent.into_iter().find(|call| call.0 == "layouts.set");
    let editor = app.panel.as_mut().unwrap().editor.as_mut().unwrap();
    editor.layout = save.unwrap().1["layout"].take();
    editor.busy = false;
    pad(&mut app, "confirm");
    assert_eq!(focused(&app), chosen);
}

#[test]
fn a_new_line_survives_the_save_in_its_pause() {
    let (_, open, key, _) = BOXES[8];
    let mut app = open();
    focus(&mut app, key);
    pad(&mut app, "confirm");
    let id = key.strip_prefix("panel:row:").unwrap();
    let tell = |app: &mut App, msg| {
        let _ = app.update(Message::Game(msg));
    };
    let saved = |app: &mut App| {
        let panel = app.panel.as_ref().unwrap();
        let save = game::Msg::SaveLines(panel.instance, id.into(), panel.dirty[id]);
        game::GAME_CALLS.with_borrow_mut(Vec::clear);
        tell(app, save);
        let sent = game::GAME_CALLS.with_borrow_mut(std::mem::take);
        let call = sent.into_iter().find(|call| call.0 == "settings.set");
        call.unwrap().1["value"].clone()
    };
    for typed in [Key::Char('-'), Key::Char('a'), Key::Line] {
        let _ = app.update(Message::Osk(typed));
    }
    assert_eq!(saved(&mut app), json!(["-a"]));
    let ok = json!({"ok": true});
    tell(
        &mut app,
        game::Msg::Panel(PanelThen::Set(id.into()), Ok(ok)),
    );
    let values = |lines: Value| {
        let values = json!({"values": {(id): {"value": lines, "source": "game"}}});
        game::Msg::Panel(PanelThen::Values, Ok(values))
    };
    tell(&mut app, values(json!(["-a"])));
    let _ = app.update(Message::Osk(Key::Char('b')));
    assert_eq!(saved(&mut app), json!(["-a", "b"]));
    // Lines set elsewhere still replace what is shown.
    tell(&mut app, values(json!(["-other"])));
    assert_eq!(text(&app, key).as_deref(), Some("-other"));
}

#[test]
fn x_deletes_while_typing_in_a_changed_row_and_never_resets_it() {
    let (_, open, key, _) = BOXES[8];
    let mut app = open();
    let id = key.strip_prefix("panel:row:").unwrap();
    let values = json!({"values": {(id): {"value": ["-ab"], "source": "game"}}});
    let _ = app.update(Message::Game(game::Msg::Panel(
        PanelThen::Values,
        Ok(values),
    )));
    focus(&mut app, key);
    assert!(game::reset_key(&app).is_some(), "X would reset it");
    pad(&mut app, "confirm");
    assert!(app.typing.is_some() && game::reset_key(&app).is_none());
    game::GAME_CALLS.with_borrow_mut(Vec::clear);
    for left in ["-a", "-"] {
        pad(&mut app, "filters");
        assert_eq!(text(&app, key).as_deref(), Some(left));
    }
    assert!(app.typing.is_some());
    let sent = game::GAME_CALLS.with_borrow_mut(std::mem::take);
    assert!(sent.iter().all(|call| call.0 != "settings.set"), "{sent:?}");
}

#[test]
fn tab_takes_the_typing_along_out_of_a_text_box() {
    for (name, open, key, _) in BOXES {
        let mut app = open();
        focus(&mut app, key);
        app.input.mode = InputMode::Keyboard;
        let task = app.update(Message::Navigate(InputMode::Keyboard, "tab"));
        assert_ne!(focused(&app), key, "{name}");
        assert!(task.units() > 0, "{name}: iced still types in the box");
    }
}
