//! Choose: asks which input and whether a file or a folder only when that is open, then
//! opens the desktop's picker.
use super::*;
use crate::i18n::t;
use crate::state::game_page::{Picker, missing_input, state_word};

pub(super) const KEY: &str = "game:choose";

pub(super) fn press(app: &mut App, game: &Game) -> Task<Message> {
    if app.game.choosing {
        return Task::none();
    }
    let mut inputs = crate::state::game_page::inputs_to_choose(game, download::listed(app, game));
    match inputs.len() {
        0 => Task::none(),
        1 => choose(app, game, inputs.remove(0)),
        _ => {
            let options = inputs
                .into_iter()
                .map(|input| {
                    let label = input["label"].as_str().unwrap_or_default().to_owned();
                    (json!({ "input": input }), label)
                })
                .collect();
            let label = t(app.language, "game.choose");
            ask(app, label, options)
        }
    }
}

fn choose(app: &mut App, game: &Game, input: Value) -> Task<Message> {
    let language = app.language;
    let kind = input["kind"].as_str().unwrap_or("file");
    if kind != "any" {
        return run(app.game.choose_input(game, &input, kind, language));
    }
    let label = missing_input(game)
        .and_then(|_| state_word(game))
        .or_else(|| input["label"].as_str().map(str::to_owned))
        .unwrap_or_else(|| t(language, "game.choose"));
    let options = [("file", "game.file"), ("folder", "game.folder")]
        .map(|(kind, key)| (json!({"input": input, "as": kind}), t(language, key)))
        .into();
    ask(app, label, options)
}

fn ask(app: &mut App, label: String, options: Vec<(Value, String)>) -> Task<Message> {
    app.game.picker = Some(Picker {
        key: KEY.into(),
        label,
        current: Value::Null,
        options,
    });
    app.focus.focus("game:pick:0");
    Task::none()
}

/// An answer to [`ask`].
pub(super) fn picked(app: &mut App, game: &Game, answer: &Value) -> Task<Message> {
    let input = &answer["input"];
    match answer["as"].as_str() {
        Some(kind) => run(app.game.choose_input(game, input, kind, app.language)),
        None => choose(app, game, input.clone()),
    }
}
