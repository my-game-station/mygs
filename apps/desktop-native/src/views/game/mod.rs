//! The game page (`views/game/GameDetail.svelte`, `GameHero.svelte`, `HeroActions.svelte`,
//! `components/PlayButton.svelte`, `PlayRecordRows.svelte`, `VariantsSheet.svelte`), the
//! take-over question (`views/dialogs/Launch.svelte`) and the game panel (`views/game-panel/GamePanelTabs.svelte`). The logic is in
//! `state/game_page.rs` and `state/game_panel.rs`; this module runs their requests through
//! the bridge, lays out their focus items and draws them.
mod about;
pub(crate) mod bring_saves;
mod choices;
pub(crate) mod controller;
mod copy;
pub(crate) mod download;
pub(crate) mod icons;
mod inputs;
pub(crate) mod mods;
pub(crate) mod native_saves;
pub(crate) mod recovery;
mod roster;
pub(crate) mod setup;
mod slide;
pub use slide::VariantMotion;
#[cfg(test)]
thread_local! {pub(crate) static GAME_CALLS:std::cell::RefCell<Vec<(&'static str,Value)>>=const{std::cell::RefCell::new(Vec::new())};}
use crate::app::{App, Message};
use crate::bridge;
use crate::focus::{Direction, GroupInfo, Item, Layout, Rect};
use crate::input::InputMode;
use crate::state::dialogs::{Dialog, answers, choice};
use crate::state::downloads as jobs;
use crate::state::game_page::setup::Phase;
use crate::state::game_page::{Ask, Hero, Request, Then, read_page};
use crate::state::game_panel::{self, Panel, PanelThen, Tab};
use crate::state::launch::{self, Answer, Step};
use crate::state::play_record;
use crate::state::titles::{self, Game, Mark, Title};
use crate::tokens::{self, Palette};
use crate::ui::button::Look;
use crate::ui::dialog::Hold;
use crate::ui::row::{End, Row, group};
use crate::ui::{self, cover::Art};
use crate::views::dialogs::app as dialogs_view;
use crate::views::window::{List, Part, Press, Sheet, Typed, Value as Shown};
use iced::widget::{Space, container, image, mouse_area, row, scrollable, stack, text};
use iced::{Background, Border, ContentFit, Element, Length, Subscription, Task};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

/// How often a launch in flight asks for its next stage (`watchLaunch`).
const LAUNCH_POLL: Duration = Duration::from_millis(750);
/// Playing stays on the strip this long before it returns into the button.
const PLAYING_SHOWN: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub enum Msg {
    Icon(icons::Key, Option<String>),
    Field(fields::Edit),
    Seated(Request, bool),
    RosterPoll,
    ToolPoll,

    Installer(maintenance::Edit),
    MaintenancePoll,
    CloudPoll,
    NativeSavePoll,
    NativeSaveEdit(usize, String),
    Frame(iced::time::Instant),
    Scrolled(f32),
    CopyReply(u64, &'static str, Result<Value, Value>),
    Mod(mods::Event),
    Setup(setup::Event),
    Reply(Then, Result<Value, Value>),
    PanelReply(u64, PanelThen, Result<Value, Value>),
    Panel(PanelThen, Result<Value, Value>),
    /// A click or A on a control by its focus key.
    Press(String),
    Edit(String, iced::widget::text_editor::Action),
    /// The whole text of an editor, from the on-screen keyboard.
    Typed(String, String),
    SaveLines(u64, String, u64),
    Adjust(String, i32),
    Poll,
    /// The launch bar shows its next step.
    Walk,
    ShownPlaying(String),
}

/// The dialog names this page opens (`s.modal`).
pub const ASK_TAKE_OVER: &str = "launch";

/// Answer, on the line of the game's open question.
const QUESTION: &str = "game:question";

/// The open page's game.
pub fn current(app: &App) -> Option<&Game> {
    let key = app.route.selected.as_deref()?;
    app.library.games.iter().find(|g| g.key() == key)
}

/// The title a game belongs to: every host's copies of it.
fn title_of(app: &App, key: &str) -> Option<Title> {
    let games = &app.library.games;
    app.library
        .titles()
        .iter()
        .find(|t| t.variants.iter().any(|&i| games[i].key() == key))
        .cloned()
}

/// The title's variants, the one that plays first leading (`variantsOf`).
fn variants(app: &App, key: &str) -> Vec<usize> {
    title_of(app, key).map_or_else(Vec::new, |t| {
        let mut list = vec![t.first];
        let mut rest = t
            .variants
            .iter()
            .copied()
            .filter(|&i| i != t.first)
            .collect::<Vec<_>>();
        let ctx = titles::PlaysFirst {
            play_first: &app.library.play_first,
            rank: &|g| app.library.rank(g),
            downloadable: Some(&|g| app.game.caps(g).download),
        };
        while !rest.is_empty() {
            let next = titles::plays_first(&app.library.games, &rest, &ctx);
            list.push(next);
            rest.retain(|&i| i != next)
        }

        list
    })
}

/// `choosePlaysFirst`: the variant leads the owner's list for its title.
pub fn choose_plays_first(list: &[String], keys: &[String], key: &str) -> Vec<String> {
    std::iter::once(key.to_owned())
        .chain(
            list.iter()
                .filter(|item| *item != key && !keys.contains(item))
                .cloned(),
        )
        .collect()
}

pub(crate) fn run(requests: Vec<Request>) -> Task<Message> {
    Task::batch(requests.into_iter().map(|r| {
        #[cfg(test)]
        if matches!(
            r.op,
            "store.install"
                | "store.update"
                | "steam.game-policy.save"
                | "store.uninstall"
                | "page.job"
                | "page.run"
                | "receiver.start"
                | "app.pick-file"
                | "game.input.set"
                | "game.build"
                | "game.saves.check"
        ) || matches!(r.then, Then::Changed(_))
        {
            GAME_CALLS.with_borrow_mut(|calls| calls.push((r.op, r.payload.clone())))
        }
        let then = r.then;
        Task::perform(bridge::call(r.op, r.payload), move |result| {
            Message::Game(Msg::Reply(then.clone(), result))
        })
    }))
}

fn run_panel(instance: u64, requests: Vec<(PanelThen, &'static str, Value)>) -> Task<Message> {
    Task::batch(requests.into_iter().map(|(then, op, payload)| {
        #[cfg(test)]
        if matches!(op, "page.set" | "page.job" | "page.run")
            || op == "settings.set"
            || op == "compatibility.game.save"
            || op.starts_with("layouts.")
            || op.starts_with("local.installer.")
        {
            GAME_CALLS.with_borrow_mut(|calls| calls.push((op, payload.clone())))
        }
        if let PanelThen::Pending(ticket) = then {
            let epoch = ticket.epoch;
            return Task::perform(ticket.send(payload), move |result| {
                Message::Game(Msg::PanelReply(
                    instance,
                    PanelThen::SourceWrite(epoch),
                    result,
                ))
            });
        }
        Task::perform(bridge::call(op, payload), move |result| {
            Message::Game(Msg::PanelReply(instance, then.clone(), result))
        })
    }))
}

/// `store.list` once at start, so the Shelf's Download knows what each store can do.
pub fn boot(app: &mut App) -> Task<Message> {
    if app.game.stores_loaded {
        return Task::none();
    }
    run(vec![Request {
        then: Then::Stores,
        op: "store.list",
        payload: json!({}),
    }])
}

/// The receiver profile with the game's own play values over it (`receiverForHost`).
fn options(app: &App, game_id: &str) -> Value {
    let mut options = app.settings["receiver"].clone();
    if !options.is_object() {
        options = json!({});
    }
    if let Some(play) = app.settings["gameOverrides"][game_id]["play"].as_object() {
        for (k, v) in play {
            options[k] = v.clone();
        }
    }
    options
}

/// Play the open page's game (`prepareLaunch`).
fn play(app: &mut App, answer: Option<Answer>) -> Task<Message> {
    let Some(game) = current(app).cloned() else {
        return Task::none();
    };
    if answer.is_none() && app.game.setup.runnable(&game) {
        if app.game.setup.active() {
            return Task::none();
        }
        app.game.setup.phase = Phase::Confirm;
        app.game.setup.error = None;
        app.route
            .open_modal(setup::MODAL, app.focus.focused.clone());
        app.focus.focus("setup:confirm");
        return Task::none();
    }
    if answer.is_none() {
        crate::views::dialogs::question::replace_play(app, &game.key());
    }
    app.game.launch_host = Some(app.library.host_name(&game.host_id));
    let options = options(app, &game.id);
    let recent = app.library.recent.clone();
    let requests = app.game.play(&game, options, &recent, answer, app.display);
    if answer.is_some() {
        return run(requests);
    }
    start(app, &game, requests)
}

/// Sends a Play, after its extension's question when the game may have one. A game that
/// runs is only shown or resumed, so nothing is asked. While another game is played the host
/// decides about this one at once, as without a question.
fn start(app: &mut App, game: &Game, requests: Vec<Request>) -> Task<Message> {
    let asks =
        game.raw["asks"] == true && !game.running() && !app.game.elsewhere(game) && !app.playing;
    if !asks || requests.is_empty() {
        return run(requests);
    }
    crate::views::dialogs::question::before_play(app, &game.host_id, &game.id, requests)
}

/// An `mygs://play` link waiting for its game: once the library lists that copy, its page
/// opens and it plays through the page's Play.
pub fn follow_link(app: &mut App) -> Task<Message> {
    let Some(pending) = &app.play_link else {
        return Task::none();
    };
    match pending.target(&app.library.games, app.now()) {
        Ok(None) => Task::none(),
        Err(()) => {
            app.play_link = None;
            Task::none()
        }
        Ok(Some(key)) => {
            app.play_link = None;
            play_copy(app, key)
        }
    }
}

/// The question of a refused launch was looked for: its strip goes, or shows the failure, and
/// focus follows the page's buttons.
pub(crate) fn question_sought(app: &mut App, asked: bool) {
    app.game.question_sought(asked);
    refocus(app);
}

/// A held Play that will not start leaves its page as before the press.
pub(crate) fn drop_start(app: &mut App) {
    app.game.drop_start();
    refocus(app);
}

fn refocus(app: &mut App) {
    let on_page = |key: &str| key.starts_with("game:");
    if app.panel.is_none() && app.focus.focused.as_deref().is_some_and(on_page) {
        focus_next(app);
    }
}

/// Presses Play on this copy's page, which opens first.
pub(crate) fn play_copy(app: &mut App, key: String) -> Task<Message> {
    if app.route.selected.as_ref() != Some(&key) {
        app.go(crate::app::Section::Library);
        app.route.selected = Some(key);
    }
    play(app, None)
}

mod shelf;
pub use shelf::{act, closes, main_action, waits};
/// Keeps the page's reads, its question and its dialog in step with the route: a page that
/// opened reads its data and takes focus on its first action, a page that closed discards
/// its check, a question opens its dialog and a closed dialog drops its question.
pub fn sync(app: &mut App) -> Task<Message> {
    save_jobs::sync(app);
    let mut tasks = Vec::new();
    // A layout swap detaches the previous game controls. In particular the
    // Shelf main action has no matching node after switching back to the grid.
    if app
        .game
        .previous_shelf
        .replace(app.library.shelf_view)
        .is_some_and(|old| old != app.library.shelf_view)
        && app.route.selected.is_none()
        && app.route.section == crate::app::Section::Library
        && (app.game_open.is_some()
            || app
                .focus
                .focused
                .as_deref()
                .is_some_and(|key| key.starts_with("shelf-")))
    {
        app.focus.focused = None;
    }
    // The router closes a copy's menu; the sheet below it then has the pad again.
    if app.route.modal != variants::MENU {
        app.game.variant_menu = None;
    }
    let replacement = variants::replacing(app);
    if app.route.selected != app.game_open {
        app.game.source = Value::Null;
        app.game.page_error = None;
        leave_panel(app);
        app.game.leaving_panel = None;
        app.game.slide = Default::default();
        app.game.sliding = false;
        app.game.variants_motion = Default::default();
        if let Some(old) = app.game_open.take()
            && let Some(game) = app.library.games.iter().find(|g| g.key() == old).cloned()
        {
            tasks.push(run(app.game.leave(&game)));
        }
        if let Some(game) = current(app).cloned() {
            app.game_open = Some(game.key());
            // A notification can open a copy without a preceding tile press.
            if !app.library.shelf_view
                && let Some(title) = title_of(app, &game.key())
            {
                app.library.focused = Some(title.key.clone());
                app.screen_return = Some(crate::views::library::tile_key(&title));
            }
            app.game.notice = None;
            tasks.push(run(app.game.open(&game)));
            tasks.push(icons::load(app));
            tasks.push(run(vec![Request {
                then: Then::Source(game.key()),
                op: "page.get",
                payload: json!({"hostId":game.host_id,"game":game.id}),
            }]));
            if game.running() {
                tasks.push(run(vec![roster::read(&game)]))
            }
            focus_first(app);
        }
    }
    // No panel has this number: the one that asked is gone.
    let typed = std::mem::take(&mut app.game.typed);
    tasks.push(send_typed(&app.settings_page.saves, u64::MAX, typed));
    if let Some(key) = replacement {
        app.game.variants_open = true;
        app.focus.focus(key)
    }
    variants::reconcile(app);
    let building = current(app)
        .filter(|g| download::listed(app, g).is_some_and(|j| jobs::is_setup(j) && !j.finished()))
        .map(Game::key);
    let before = std::mem::replace(&mut app.game.building, building);
    if app.game.building.is_none()
        && before.is_some()
        && before == app.route.selected
        && let Some(game) = current(app)
    {
        // The setup ended: the game is ready, or offers Setup again.
        tasks.push(run(vec![read_page(&game.id)]));
        tasks.push(crate::views::library::read_hosts(app, false));
    }
    app.game.variants_motion.sync(
        app.game.variants_open,
        app.reduced_motion(),
        app.motion_input.unwrap_or_else(iced::time::Instant::now),
    );
    let running = current(app).is_some_and(Game::running);
    if let Some(panel) = &mut app.panel {
        panel.running = running
    }
    tasks.push(installation::sync(app));
    tasks.push(setup::signed_in(app));
    let name = app.game.ask.is_some().then_some(ASK_TAKE_OVER);
    let ours = app.route.modal == ASK_TAKE_OVER;
    match name {
        Some(name) if app.route.modal.is_empty() => {
            let focused = app.focus.focused.clone();
            app.route.open_modal(name, focused);
            let mut asked = questions::window(app).into_iter().flat_map(|w| w.answers);
            if let Some(first) = asked.find(|c| c.initial) {
                app.focus.focus(format!("ask:{}", first.key));
            }
        }
        None if ours => {
            app.route.modal.clear();
            if let Some(key) = app.route.focus_before.take() {
                app.focus.focus(key);
            }
        }
        _ => {}
    }
    Task::batch(tasks)
}

/// Focus on the page's first action (`initialFocus` of `.hero-actions`).
fn focus_first(app: &mut App) {
    let Some(game) = current(app) else {
        return;
    };
    if game.host_id == "local" && game.running() && !launches(app, game) {
        app.focus.focus("game:close");
        return;
    }
    focus_next(app);
}

fn launches(app: &App, game: &Game) -> bool {
    let launch = app.game.launch.as_ref();
    launch.is_some_and(|l| l.game == game.key())
}

/// It takes a press, or will in a moment. Play keeps its focus while it shows how far the
/// start is.
fn can_focus(app: &App, game: &Game, hero: &Hero) -> bool {
    hero.works() || launches(app, game) || app.game.busy
}

/// Focus on the first action that takes a press. Never by itself on Cancel or Close game: the
/// next press may come before anyone sees where focus went.
fn focus_next(app: &mut App) {
    let Some(game) = current(app) else {
        return;
    };
    let count = variants(app, &game.key()).len();
    let heroes = download::heroes(app, game, count);
    // A question opens on its filled answer.
    let filled = heroes.iter().find(|h| matches!(h, Hero::Choice(.., true)));
    let ends = |h: &Hero| {
        matches!(
            h,
            Hero::Cancel | Hero::JobCancel(_) | Hero::CloseGame { .. }
        )
    };
    let works = |h: &&Hero| can_focus(app, game, h) && !ends(h);
    if let Some(first) = filled.or_else(|| heroes.iter().find(works)) {
        app.focus.focus(first.key());
        app.focus.stands_in = !first.is_main();
    }
}

/// The page itself has the pad, nothing over it.
pub(crate) fn on_page(app: &App) -> bool {
    app.route.selected.is_some()
        && app.route.modal.is_empty()
        && !crate::views::library::embedded(app)
        && layer_items(app).is_none()
}

/// The focused control is gone or takes no press any more, as when Download became Pause or the
/// host went offline: focus goes to what stands in its place, and back when that was no main action
/// and there is one again.
pub(crate) fn keep_focus(app: &mut App) {
    if !on_page(app) {
        return;
    }
    let ours = |key: &str| {
        ["game:", "job:", "record:"]
            .iter()
            .any(|p| key.starts_with(p))
    };
    let lost = match app.focus.focused.as_deref() {
        // The keyboard may leave the page's controls.
        None => app.input.mode == InputMode::Controller,
        Some(key) if ours(key) => {
            let (mut items, mut groups) = Default::default();
            self::items(app, &mut items, &mut groups);
            !items.iter().any(|i| i.key == key) || app.focus.stands_in
        }
        Some(_) => false,
    };
    if lost {
        focus_next(app);
    }
}

/// Down on the page's last control goes on to what stands below it.
pub(crate) fn scroll_on(app: &App) -> Task<Message> {
    let y = app.window_size.height / 4.;
    let offset = scrollable::AbsoluteOffset { x: 0., y };
    iced::widget::operation::scroll_by("game-page", offset)
}

/// The page asks which progress a held up launch replaces.
pub(crate) fn asks_about_progress(app: &App) -> bool {
    app.panel.is_none()
        && app
            .game
            .launch
            .as_ref()
            .filter(|l| Some(&l.game) == app.route.selected.as_ref())
            .and_then(|l| l.choice.as_ref())
            .is_some_and(|c| c.actions.iter().any(|a| a.replaces_progress()))
}

mod layout;
pub use layout::{items, layer_items};
use layout::{maintenance_rows, panel_keys};

mod questions;
pub(crate) use questions::window;
pub use questions::{beside, overlay};

/// Confirm (A, Enter) on one of the page's controls; `None` when the key is not the page's.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    let page = key.starts_with("game:")
        || key.starts_with("record:")
        || key.starts_with("runtime:")
        || key.starts_with("setup:")
        || key.starts_with("ask:")
        || key.starts_with("panel:")
        || key.starts_with("variant")
        || key == "chrome:notifications";
    page.then(|| press(app, key))
}

fn press(app: &mut App, key: &str) -> Task<Message> {
    if key == "panel:act:import" || app.panel.as_ref().is_some_and(|p| p.copy.is_some()) {
        return copy::press(app, key);
    }
    if let Some(action) = key.strip_prefix("panel:env:") {
        return maintenance::action(app, action);
    }
    if key == "chrome:notifications" {
        return app.update(Message::Chrome(crate::shell::chrome::Chrome::Notifications));
    }
    if let Some(id) = key.strip_prefix(game_panel::native_saves::PREFIX) {
        return native_saves::press(app, id);
    }
    if key == "panel:close" && native_saves::cancel_on_close(app) {
        return native_saves::press(app, "cancel");
    }
    if app.panel.as_ref().is_some_and(|p| p.native_saves.ready()) {
        if key == "panel:close" {
            return native_saves::press(app, "cancel");
        }
        return Task::none();
    }
    if app.game.picker.is_some() {
        if key == "game:dismiss-choice" {
            choices::close(app);
            return Task::none();
        }
        return choices::pick(app, key);
    }
    if app.panel.is_some() && !key.starts_with("panel:") {
        return Task::none();
    }
    if key.starts_with("panel:") && app.panel.is_none() && !app.game.variants_open {
        return Task::none();
    }
    if key.starts_with("panel:source:") || key.starts_with("panel:field:") {
        return fields::press(app, key);
    }
    if (key.starts_with("panel:row:") || key.starts_with("record:")) && choices::open(app, key) {
        return Task::none();
    }

    if key == controller::KEY || app.panel.as_ref().is_some_and(|p| p.editor.is_some()) {
        return controller::press(app, key);
    }

    if app.game.setup.phase == Phase::Confirm {
        return setup::press(app, key);
    }
    if app.route.modal == recovery::RUNTIME {
        return recovery::handle(app, key);
    }
    if key == "game:cancel" && app.game.setup.active() {
        app.game.setup.cancel();
        app.focus.focus("game:play");
        return Task::none();
    }

    let Some(game) = current(app).cloned() else {
        return Task::none();
    };
    let host = app.library.host_name(&game.host_id);
    if key.starts_with("game:seat:") {
        return roster::press(app, &game, key);
    }
    if key == "game:source"
        && let Some(item) = hero::source_button(app, &game)
    {
        return run(vec![Request {
            then: Then::Source(game.key()),
            op: if item["job"] == true {
                "page.job"
            } else {
                "page.run"
            },
            payload: json!({"game":game.id,"hostId":game.host_id,"item":item["id"]}),
        }]);
    }
    if let Some(id) = key.strip_prefix("game:choice:") {
        return recovery::choose(app, id);
    }
    if let Some(answer) = key.strip_prefix("ask:") {
        let task = match answer {
            "take-over" => run(app.game.answer(Answer::TakeOver, app.display)),
            "continue-here" => run(app.game.answer(Answer::ContinueHere, app.display)),
            "watch" => run(app.game.answer(Answer::Watch, app.display)),
            _ => {
                app.game.ask = None;
                Task::none()
            }
        };
        return Task::batch([task, sync(app)]);
    }
    if key.starts_with("panel:toggle:") {
        return mods::edit(app, key, None, 0);
    }
    if key == "panel:keep-runtime" {
        return run(app.game.keep_runtime(&game));
    }
    if key == "panel:act:patch" {
        return maintenance::action(app, "patch");
    }
    if let Some(rest) = key.strip_prefix("panel:") {
        return panel_press(app, &game, rest);
    }
    if key.starts_with("variant-menu:") {
        return variants::menu_action(app, key);
    }
    if key.starts_with("variant:") {
        return variants::act(app, key);
    }
    match key {
        "game:back" => return Task::done(Message::Navigate(InputMode::Mouse, "back")),
        "game:play" if app.game.playable(&game) => return play(app, None),
        "game:cancel" => return run(app.game.cancel()),
        "game:download" => return run(app.game.download(&game, &host)),
        inputs::KEY => return inputs::press(app, &game),
        "game:setup" => return run(app.game.set_up(&game)),
        "game:setup-options" => {
            let task = open_panel(app);
            if let Some(panel) = &mut app.panel {
                // The page already lists them; the panel reads it again.
                panel.page = app.game.source.clone();
                if panel.tabs().contains(&Tab::Source) {
                    panel.initial = false;
                    panel.tab = Tab::Source;
                    app.focus.focus(Tab::Source.key());
                }
            }
            return task;
        }
        "game:variants" => {
            app.game.variants_open = true;
            if let Some(first) = layer_items(app).and_then(|(items, _)| items.into_iter().next()) {
                app.focus.focus(first.key);
            }
        }
        "game:close" => {
            dialogs_view::open(app, Dialog::CloseSession(game.host_id.clone()));
            return Task::none();
        }
        QUESTION => {
            if let Some(id) = app.asks.about(&game.key()).map(|ask| ask.id.clone()) {
                crate::views::dialogs::question::open(app, &id);
            }
        }
        "game:more" => return open_panel(app),
        "game:favorite" => return mark(app, &game, Mark::Favorite),
        "record:status" => return step_record(app, &game, "status", 1),
        "record:rating" => return step_record(app, &game, "rating", 1),
        "record:screenshot" => return run(app.game.screenshot(&game)),
        _ => {}
    }
    Task::none()
}

fn mark(app: &mut App, game: &Game, mark: Mark) -> Task<Message> {
    match title_of(app, &game.key()) {
        Some(title) => {
            let effects = app.library.set_mark(&title, mark);
            crate::views::library::run_effects(&app.settings_page.saves, effects)
        }
        None => Task::none(),
    }
}

fn step_record(app: &mut App, game: &Game, field: &str, by: i32) -> Task<Message> {
    let record = app
        .game
        .records
        .get(&game.key())
        .and_then(|v| v.record.clone());
    let Some(record) = record else {
        return Task::none();
    };
    let requests = if field == "status" {
        let next = play_record::next_status(record["status"].as_str(), by);
        app.game.set_status(game, next)
    } else {
        let next = play_record::next_rating(record["rating"].as_u64(), by);
        app.game.set_rating(game, next)
    };
    run(requests)
}

mod panel_actions;
pub use panel_actions::{navigate_panel, open_panel, reset_key};
use panel_actions::{panel_press, panel_step};

/// Left and Right step a focused value row (status, rating, a panel row) instead of moving
/// focus (`adjustFocusedControl`).
pub fn step(app: &mut App, direction: Direction) -> Option<Task<Message>> {
    if let Some(by) = ui::steps(direction)
        && let Some(k) = app.focus.focused.clone()
        && let Some(action) = k.strip_prefix("panel:env:")
        && action.starts_with("disc-file:")
    {
        return Some(maintenance::adjust(app, action, by));
    }
    if app.panel.is_none() && app.route.modal.is_empty() && app.route.selected.is_some() {
        match (app.focus.focused.as_deref(), direction) {
            (Some("game:play" | "game:cancel"), Direction::Up) if app.game.launch.is_some() => {
                app.focus.focus("chrome:notifications");
                return Some(Task::none());
            }
            (Some("chrome:notifications"), Direction::Down) => {
                focus_first(app);
                return Some(Task::none());
            }
            _ => {}
        }
    }

    if app.panel.as_ref().is_some_and(maintenance::active) {
        return None;
    }
    if app.panel.as_ref().is_some_and(|p| p.editor.is_some()) {
        return Some(controller::step(app, direction));
    }

    if let Some(task) = panel_actions::move_row(app, direction) {
        return Some(task);
    }
    if let Some(panel) = &mut app.panel
        && let Some(id) = app
            .focus
            .focused
            .as_deref()
            .and_then(|s| s.strip_prefix("panel:source:"))
        && let Some(by) = ui::steps(direction)
        && panel.source_field(id).is_some_and(|(_, item)| {
            matches!(
                item["kind"].as_str(),
                Some("switch" | "number" | "choice" | "slider" | "colour")
            )
        })
    {
        return Some(run_panel(
            panel.instance,
            panel.source_request(id, by).into_iter().collect(),
        ));
    }
    if let Some(panel) = &app.panel
        && panel.field.is_none()
        && panel.copy.is_none()
        && panel.restoring.is_none()
        && !panel.native_saves.ready()
        && let Some(key) = app.focus.focused.as_deref()
    {
        if key.starts_with("panel:tab:") && direction == Direction::Right {
            if let Some(first) = panel_keys(app, panel).first() {
                app.focus.focus(first.clone())
            }
            return Some(Task::none());
        }
        if direction == Direction::Left
            && key.starts_with("panel:")
            && !key.starts_with("panel:tab:")
            && !key.starts_with("panel:row:")
        {
            app.focus.focus(panel.tab.key());
            return Some(Task::none());
        }
    }
    if let Some(task) = variants::navigate(app, direction) {
        return Some(task);
    }
    let by = ui::steps(direction)?;
    let key = app.focus.focused.clone()?;
    let game = current(app).cloned()?;
    match key.as_str() {
        "record:status" => Some(step_record(app, &game, "status", by)),
        "record:rating" => Some(step_record(app, &game, "rating", by)),
        _ => key
            .strip_prefix("panel:row:")
            .map(|k| panel_step(app, k, by)),
    }
}

/// Takes the panel away. What was typed in its last moment is still saved: `sync` sends it.
fn leave_panel(app: &mut App) -> Option<Panel> {
    let mut panel = app.panel.take()?;
    app.game.typed.extend(panel.take_typed());
    Some(panel)
}

/// Sends typed lines with the other saves, so a quit waits for them and asks when one failed.
fn send_typed(
    saves: &crate::state::settings::Saves,
    instance: u64,
    calls: impl IntoIterator<Item = game_panel::fields::Call>,
) -> Task<Message> {
    Task::batch(calls.into_iter().map(|(then, op, payload)| {
        #[cfg(test)]
        GAME_CALLS.with_borrow_mut(|calls| calls.push((op, payload.clone())));
        let saves = saves.clone();
        saves.begin();
        Task::perform(
            async move {
                let key = format!("{}:{}", payload["gameId"], payload["key"]);
                let result = bridge::call(op, payload).await;
                saves.finish(&key, &result);
                result
            },
            move |result| Message::Game(Msg::PanelReply(instance, then.clone(), result)),
        )
    }))
}

/// What was typed in the open panel a moment ago, sent before a quit.
pub(crate) fn save_typed(app: &mut App) -> Task<Message> {
    let Some(panel) = &mut app.panel else {
        return Task::none();
    };
    let calls = panel.take_typed();
    for call in &calls {
        panel.sent(Some(call));
    }
    send_typed(&app.settings_page.saves, panel.instance, calls)
}

/// Something else is open over the page and its panel (a dialog, the numbers of a request to
/// join, Notifications), so Back is that layer's.
pub fn covered(app: &App) -> bool {
    let own = ["", recovery::RUNTIME, setup::MODAL, ASK_TAKE_OVER];
    !own.contains(&app.route.modal.as_str())
}

/// Back closes the panel or the Variants sheet first; true when it did.
pub fn close_layer(app: &mut App) -> bool {
    if copy::close(app) || maintenance::back(app) {
        return true;
    }
    if fields::close(app) {
        return true;
    }
    if choices::close(app) {
        return true;
    }
    if app.panel.as_ref().is_some_and(|p| p.editor.is_some()) {
        controller::back(app);
        return true;
    }

    if app.route.modal == recovery::RUNTIME {
        recovery::close(app);
        return true;
    }
    if app.game.setup.active() && app.route.modal.is_empty() {
        app.game.setup.cancel();
        app.focus.focus("game:play");
        return true;
    }
    if app.game.setup.phase == Phase::Confirm {
        let _ = setup::press(app, "setup:cancel");
        return true;
    }

    if let Some(p) = &mut app.panel
        && p.restoring.is_some()
    {
        if !p.busy
            && let Some(b) = p.restoring.take()
        {
            p.error = None;
            app.focus.focus(format!(
                "panel:backup:{}",
                b["id"].as_str().unwrap_or_default()
            ));
        }
        return true;
    }
    if let Some(mut panel) = leave_panel(app) {
        app.focus.focus(
            panel
                .return_focus
                .take()
                .unwrap_or_else(|| "game:more".into()),
        );
        if let Some(original) = app.game.variant_return.take() {
            app.route.selected = Some(original);
            app.focus.focus("game:play")
        }
        app.game.leaving_panel = Some(Box::new(panel));
        slide::start(app, false);
        return true;
    }
    if app.game.variants_open {
        app.game.variants_open = false;
        app.focus.focus("game:variants");
        return true;
    }
    if app.route.modal == ASK_TAKE_OVER {
        // The router closes the dialog and returns focus; the question goes with it.
        app.game.ask = None;
    }
    false
}

mod update;
pub use update::update;
/// The launch poll, only while a launch waits for its next stage.
pub fn subscription(app: &App) -> Option<Subscription<Message>> {
    let mut subs = vec![];
    if app.route.modal == recovery::RUNTIME && app.game.recovery.job.is_some() {
        subs.push(iced::time::every(Duration::from_secs(1)).map(|_| Message::Game(Msg::ToolPoll)))
    }
    if current(app).is_some_and(Game::running) {
        subs.push(iced::time::every(Duration::from_secs(2)).map(|_| Message::Game(Msg::RosterPoll)))
    }

    if app.game.variants_motion.moving
        || app.game.sliding
        || app.panel.as_ref().is_some_and(|p| p.reveal.is_some())
    {
        subs.push(iced::window::frames().map(|now| Message::Game(Msg::Frame(now))))
    }
    if app.panel.as_ref().is_some_and(|p| p.maintenance.polling()) {
        subs.push(
            iced::time::every(Duration::from_secs(1)).map(|_| Message::Game(Msg::MaintenancePoll)),
        )
    }
    if app
        .panel
        .as_ref()
        .is_some_and(|p| p.tab == Tab::Saves && p.cloud.enabled())
    {
        subs.push(iced::time::every(Duration::from_secs(4)).map(|_| Message::Game(Msg::CloudPoll)));
    }
    if app.panel.as_ref().is_some_and(|p| p.native_saves.polling()) {
        subs.push(iced::time::every(LAUNCH_POLL).map(|_| Message::Game(Msg::NativeSavePoll)));
    }
    if !app.reduced_motion() && app.game.launch.as_ref().is_some_and(|l| l.behind()) {
        subs.push(iced::time::every(tokens::MOTION_DRILL).map(|_| Message::Game(Msg::Walk)))
    }
    // Nothing has started while Play waits for its question.
    if app.game.poll().is_some() && !app.asks.holds_play() {
        subs.push(iced::time::every(LAUNCH_POLL).map(|_| Message::Game(Msg::Poll)))
    }
    if app
        .panel
        .as_ref()
        .is_some_and(|p| matches!(p.tab, Tab::Mods | Tab::Source))
    {
        subs.push(iced::event::listen_with(mods::listen))
    }
    (!subs.is_empty()).then(|| Subscription::batch(subs))
}

fn lit(app: &App, key: &str) -> bool {
    crate::views::library::lit(app, key)
}

/// The page's text boxes, for the on-screen keyboard.
pub fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    native_saves::field(app, key)
        .or_else(|| fields::text_field(app, key))
        .or_else(|| maintenance::text_field(app, key))
        .or_else(|| {
            let id = key.strip_prefix("panel:row:")?.to_owned();
            if current(app).is_some_and(|game| game_panel::live::panel_locked(game, &id)) {
                return None;
            }
            Some(crate::osk::Field {
                value: app.panel.as_ref()?.editors.get(&id)?.text(),
                secure: false,
                lines: true,
                input: Box::new(move |v| Message::Game(Msg::Typed(id.clone(), v))),
                submit: None,
            })
        })
}

/// A control the pointer can land focus on (`hoverGame`'s rule for every control).
fn hot<'a>(content: Element<'a, Message>, key: &str) -> Element<'a, Message> {
    mouse_area(ui::found(key, content))
        .on_enter(Message::Hover(key.to_owned()))
        .on_exit(Message::Unhover(key.to_owned()))
        .into()
}

fn press_msg(key: &str) -> Message {
    Message::Game(Msg::Press(key.to_owned()))
}

pub(crate) mod extension;
mod fields;
pub(crate) mod hero;
mod installation;
pub(crate) mod local_date;
pub(crate) mod maintenance;
pub(crate) mod save_jobs;
mod sections;
pub(crate) mod variants;
pub use hero::view;
use sections::{play_status, question, record_group};
#[cfg(test)]
pub(crate) use variants::WIDTH as VARIANTS_WIDTH;
use variants::view as variants_view;

mod panel;
#[cfg(test)]
mod panel_tests;
#[cfg(test)]
mod tests;
