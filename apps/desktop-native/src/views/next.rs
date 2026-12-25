//! What comes after a recomp is installed: its game file is chosen, it is set up, then it plays.
//! The Store and Settings say the next of these and lead to the game's page, which does it.
use crate::app::{App, Message, Section};
use crate::i18n::{t, tr, tr_with};
use crate::state::banners::{Action, Severity};
use crate::state::downloads;
use crate::state::game_page::{missing_input, setup_action};
use crate::state::titles::Game;
use iced::Task;
use serde_json::Value;

/// A recomp that was just installed, until the library lists its game.
#[derive(Clone, Debug)]
pub struct Fresh {
    pub id: String,
    pub name: String,
    pub repository: String,
}

/// The one game on this device that came with the recomp `id`. An emulator has as many games as
/// there are files for it, so it leads to none of them, also when that is one.
pub fn game<'a>(app: &'a App, id: &str) -> Option<&'a Game> {
    let games = app.library.games.iter();
    let mut own = games.filter(|g| g.host_id == "local" && g.raw["extension"] == id);
    let game = own.next().filter(|_| own.next().is_none())?;
    (game.raw["recomp"] == true).then_some(game)
}

/// The extension that this copy came with, when it is that extension's one game.
pub fn extension_of<'a>(app: &App, copy: &'a Game) -> Option<&'a str> {
    let id = copy.text("extension")?;
    (game(app, id)?.key() == copy.key()).then_some(id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Choose,
    Setup(&'static str),
    /// Its setup runs.
    Working,
    Play,
    /// Only its page can say more.
    Open,
}

pub fn step(app: &App, game: &Game) -> Step {
    let mut jobs = app.downloads.jobs().into_iter();
    let works = jobs.any(|job| {
        let of = crate::views::downloads::game_of(app, &job).map(Game::key);
        downloads::is_setup(&job) && !job.finished() && of == Some(game.key())
    });
    if works {
        Step::Working
    } else if game.installed() {
        Step::Play
    } else if missing_input(game).is_some() {
        Step::Choose
    } else {
        setup_action(game).map_or(Step::Open, Step::Setup)
    }
}

impl Step {
    pub fn words(self, app: &App) -> String {
        let key = match self {
            Step::Choose => "game.chooseFile",
            Step::Setup("build") => "game.setup",
            Step::Setup(_) => "game.rebuild",
            Step::Working => "game.settingUp",
            Step::Play => return tr("Play").into(),
            Step::Open => "extstore.open",
        };
        t(app.language, key)
    }
    pub fn icon(self) -> &'static str {
        match self {
            Step::Choose => "folder",
            Step::Setup(_) => "wrench",
            Step::Working => "loader-circle",
            Step::Play => "play",
            Step::Open => "arrow-right",
        }
    }
    /// The control of the game's page that does it.
    fn control(self) -> Option<&'static str> {
        match self {
            Step::Choose => Some("game:choose"),
            Step::Setup(_) => Some("game:setup"),
            Step::Play => Some("game:play"),
            Step::Working | Step::Open => None,
        }
    }
}

/// Opens the page of the extension's game and does the next step there.
pub fn follow(app: &mut App, id: &str) -> Task<Message> {
    let Some(game) = game(app, id) else {
        return Task::none();
    };
    let (key, control) = (game.key(), step(app, game).control());
    app.go(Section::Library);
    app.route.selected = Some(key);
    control.map_or_else(Task::none, |control| {
        Task::done(Message::Game(crate::views::game::Msg::Press(
            control.into(),
        )))
    })
}

/// Follows the library: the open extension's page in Settings names its game and the next step,
/// and a recomp that was installed meanwhile says so once, with the way to its game.
pub fn sync(app: &mut App) {
    let detail = app.settings_page.pages.detail.as_ref();
    let named = detail.map(|d| d.id.clone()).and_then(|id| {
        let game = game(app, &id)?;
        Some((game.title.clone(), step(app, game).words(app)))
    });
    if let Some(detail) = &mut app.settings_page.pages.detail {
        detail.game = named;
    }
    let Some(fresh) = &app.store.fresh else {
        return;
    };
    let Some(target) = game(app, &fresh.id).map(|g| g.id.clone()) else {
        return;
    };
    // Its page in the Store shows the next step by itself.
    let shown = app.store.open && app.store.state.open.as_ref() == Some(&fresh.repository);
    let words = tr_with("{name} is installed", &[("name", &fresh.name)]);
    app.store.fresh = None;
    if !shown {
        app.notify(&words, Severity::Info, Some(Action::OpenGame(target)));
    }
}

/// Whether the entry of the Store leads on to a game, and with which step.
pub fn of_entry(app: &App, item: &Value) -> Option<Step> {
    let id = item["id"].as_str().filter(|_| item["installed"] == true)?;
    Some(step(app, game(app, id)?))
}
