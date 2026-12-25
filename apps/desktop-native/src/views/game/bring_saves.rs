//! Bring saves: copies the saves of another install of the game over to a recomp. The
//! owner picks a folder, sees what the host found there, and says yes to exactly that.
use super::*;
use crate::i18n::t;
use crate::state::dialogs::FoundSaves;

/// Offered for a recomp that is set up, and not for another copy of its game.
pub(super) fn available(app: &App, game: &Game) -> bool {
    game.installed() && game.online && crate::views::next::extension_of(app, game).is_some()
}

pub(super) fn pick(app: &mut App, game: &Game) -> Task<Message> {
    if app.game.bringing.is_some() || !available(app, game) {
        return Task::none();
    }
    app.game.bringing = Some(game.key());
    run(vec![Request {
        then: Then::SavesPicked(game.key()),
        op: "app.pick-file",
        payload: json!({"mode": "folder"}),
    }])
}

pub(super) fn picked(app: &mut App, key: &str, result: Result<Value, Value>) -> Task<Message> {
    match result.map(|reply| reply["path"].as_str().map(str::to_owned)) {
        Ok(Some(path)) if !path.is_empty() => check(app, key, path),
        // Cancelled.
        Ok(_) => {
            app.game.bringing = None;
            Task::none()
        }
        Err(error) => refuse(app, &error),
    }
}

/// Asks what the folder holds. The host writes nothing.
fn check(app: &mut App, key: &str, path: String) -> Task<Message> {
    let mut games = app.library.games.iter();
    let Some(id) = games.find(|g| g.key() == key).map(|g| g.id.clone()) else {
        app.game.bringing = None;
        return Task::none();
    };
    app.game.bringing = Some(key.to_owned());
    run(vec![Request {
        then: Then::SavesChecked(key.to_owned(), path.clone()),
        op: "game.saves.check",
        payload: json!({"game": id, "path": path}),
    }])
}

pub(super) fn checked(
    app: &mut App,
    key: &str,
    path: String,
    result: Result<Value, Value>,
) -> Task<Message> {
    let reply = match result {
        Ok(reply) if reply["ok"] != false => reply,
        Ok(error) | Err(error) => return refuse(app, &error),
    };
    app.game.bringing = None;
    let mut games = app.library.games.iter();
    let (Some(found), Some(token), Some(game)) = (
        FoundSaves::read(&reply["found"]),
        reply["token"].as_str(),
        games.find(|g| g.key() == key),
    ) else {
        return refuse(app, &Value::Null);
    };
    // The owner went on to something else, or another question came up meanwhile.
    if app.route.selected.as_deref() != Some(key) || !app.route.modal.is_empty() {
        return Task::none();
    }
    let dialog = Dialog::BringSaves {
        game: key.to_owned(),
        id: game.id.clone(),
        name: super::variants::label(game),
        path,
        token: token.to_owned(),
        found,
        existing: FoundSaves::read(&reply["existing"]),
    };
    dialogs_view::open(app, dialog);
    Task::none()
}

/// The host refused the copy; saves that changed since they were shown are read again.
pub(crate) fn refused(
    app: &mut App,
    key: &str,
    path: String,
    error: &Value,
) -> Option<Task<Message>> {
    (error["code"] == "saves-changed").then(|| check(app, key, path))
}

fn refuse(app: &mut App, error: &Value) -> Task<Message> {
    app.game.bringing = None;
    let words = words(app, error);
    app.game.notice = Some((words, true));
    Task::none()
}

/// Why it did not happen, by the refusal's code.
pub(crate) fn words(app: &App, error: &Value) -> String {
    let key = match error["code"].as_str().unwrap_or_default() {
        "saves-not-found" => "saves.bring.notFound",
        "saves-changed" => "saves.bring.changed",
        "saves-unsafe" => "saves.bring.unsafe",
        "saves-too-large" => "saves.bring.tooLarge",
        "saves-setup-first" => "saves.bring.setupFirst",
        "busy" => "saves.bring.busy",
        "host-busy" => "saves.bring.hostBusy",
        _ => "saves.bring.failed",
    };
    t(app.language, key)
}
