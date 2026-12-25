//! One list for the game page's status, rating and registry choices.
use super::*;
use crate::state::game_page::Picker;
use ui::choice::At;

const OPTION: &str = "game:pick:";

pub(super) fn open(app: &mut App, key: &str) -> bool {
    let Some(game) = current(app) else {
        return false;
    };
    let picker = if let Some(field) = key.strip_prefix("record:") {
        let Some(record) = app
            .game
            .records
            .get(&game.key())
            .and_then(|v| v.record.as_ref())
        else {
            return false;
        };
        let options = match field {
            "status" => play_record::statuses()
                .iter()
                .map(|(value, label)| (json!(value), label.to_string()))
                .collect(),
            "rating" => (0..=5)
                .map(|n| {
                    let value = (n != 0).then_some(n);
                    (json!(value), play_record::rating_name(value))
                })
                .collect(),
            _ => return false,
        };
        Picker {
            key: key.into(),
            options,
            current: record[field].clone(),
            label: crate::i18n::t(app.language, &format!("play.{field}")),
        }
    } else if let Some(name) = key.strip_prefix("panel:row:")
        && let Some(p) = &app.panel
        && !game_panel::live::panel_locked(game, name)
        && let Some(def) = p.definitions.get(name)
        && def["kind"] == "choice"
    {
        let options = p.options(name, def);
        if options.is_empty() {
            return false;
        }
        Picker {
            key: key.into(),
            options,
            current: p.current(name, def),
            label: game_panel::named(name, None, &def["label"]),
        }
    } else {
        return false;
    };
    app.focus
        .focus(format!("{OPTION}{}", picker.selected().unwrap_or(0)));
    app.game.picker = Some(picker);
    true
}
pub(super) fn close(app: &mut App) -> bool {
    let Some(picker) = app.game.picker.take() else {
        return false;
    };
    app.focus.focus(picker.key);
    true
}
pub(super) fn pick(app: &mut App, key: &str) -> Task<Message> {
    let Some(index) = key
        .strip_prefix(OPTION)
        .and_then(|s| s.parse::<usize>().ok())
    else {
        return Task::none();
    };
    let Some(picker) = app.game.picker.take() else {
        return Task::none();
    };
    app.focus.focus(picker.key.clone());
    let Some((value, _)) = picker.options.get(index) else {
        return Task::none();
    };
    let Some(game) = current(app).cloned() else {
        return Task::none();
    };
    if let Some(id) = picker.key.strip_prefix("panel:source:")
        && let Some(p) = &mut app.panel
    {
        return run_panel(
            p.instance,
            p.source_write(id, value.clone()).into_iter().collect(),
        );
    }
    match picker.key.as_str() {
        inputs::KEY => inputs::picked(app, &game, value),
        "record:status" => run(app
            .game
            .set_status(&game, value.as_str().unwrap_or_default())),
        "record:rating" => run(app.game.set_rating(&game, value.as_u64())),
        key => {
            if let Some(field) = key.strip_prefix("panel:row:")
                && !game_panel::live::panel_locked(&game, field)
                && let Some(panel) = &app.panel
            {
                let request = panel.set(field, value.clone());
                panel_actions::save(app, request)
            } else {
                Task::none()
            }
        }
    }
}
/// A file or a folder: a question that no row asks has a window of rows.
pub(super) fn sheet(picker: &Picker) -> Option<Sheet> {
    let row = |(i, (_, label)): (usize, &(Value, String))| {
        Part::Action(crate::state::menu::Item {
            key: format!("{OPTION}{i}"),
            label: label.clone(),
            icon: None,
            danger: false,
            opens: true,
        })
    };
    (picker.key == inputs::KEY).then(|| Sheet {
        title: picker.label.clone(),
        body: picker.options.iter().enumerate().map(row).collect(),
        kind: ui::dialog::Kind::Menu,
        ..Default::default()
    })
}
/// The values of a row, open at it.
pub(super) fn list<'a>(app: &'a App, picker: &Picker, p: Palette) -> Option<Element<'a, Message>> {
    let at = match picker.key.as_str() {
        inputs::KEY => return None,
        "record:status" => &app.game.status_anchor,
        "record:rating" => &app.game.rating_anchor,
        _ => &app.choice_anchor,
    };
    let names = picker.options.iter().map(|(_, name)| name.clone());
    let options = ui::choice::Options {
        options: ui::choice::options(names, picker.selected()),
        focused: crate::views::option_at(app, OPTION),
        fill: f32::from(app.input.mode.shows_focus()),
        palette: p,
    };
    let choose = |i: usize| press_msg(&format!("{OPTION}{i}"));
    let dismiss = press_msg("game:dismiss-choice");
    let at = At::Anchor(at);
    Some(options.open(at, &picker.label, OPTION, hot, choose, dismiss))
}
