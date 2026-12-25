//! Pointer and keyboard menu. Remember the cover independently of settled details.
use super::*;
use crate::i18n::tr;
use crate::state::menu::{Item as Entry, Menu};
use crate::views::game;
pub const MODAL: &str = "library-context";
pub fn active(app: &App) -> bool {
    app.route.modal == MODAL
}
fn entries(app: &App) -> Vec<(&'static str, &'static str, &'static str)> {
    let details = ("details", tr("Game details"), "info");
    let mut entries = vec![];
    if let Some(t) = app
        .library
        .titles()
        .iter()
        .find(|t| Some(&t.key) == app.library.context.as_ref())
    {
        let g = &app.library.games[t.first];
        if let Some((label, icon)) = game::main_action(app, g) {
            let key = if g.installed() { "play" } else { "download" };
            entries.push((key, label, icon))
        }
        entries.extend([
            details,
            ("options", tr("Game settings"), "sliders-horizontal"),
        ]);
        // buildGameMenu only offers Maintenance for a recognised source
        // or a paired host that advertises uninstall.
        let local = g.host_id == "local" && g.source.eq_ignore_ascii_case("local");
        if local
            || (g.host_id == "local" && app.game.store_of(g).is_some())
            || app.game.caps(g).uninstall
        {
            entries.push(("maintenance", tr("Maintenance"), "wrench"))
        }
        entries.extend([
            (
                "favorite",
                if app.library.marked(t, Mark::Favorite) {
                    tr("Remove favorite")
                } else {
                    tr("Add favorite")
                },
                "heart",
            ),
            (
                "hidden",
                if app.library.marked(t, Mark::Hidden) {
                    tr("Show")
                } else {
                    tr("Hide")
                },
                "eye-off",
            ),
        ]);
        if local {
            entries.push(("remove-local", tr("Remove from library"), "trash-2"))
        }
    } else {
        entries.push(details);
    }
    entries
}
pub fn open(app: &mut App, key: String) {
    if !app.route.on_shelf() || !app.route.modal.is_empty() {
        return;
    }
    app.route.open_modal(MODAL, Some(format!("tile:{key}")));
    app.library.context = Some(key);
    app.focus.focus(entries(app)[0].0)
}
pub fn act(app: &mut App, key: &str) -> Task<Message> {
    if !active(app) {
        return Task::none();
    }
    // The menu stays attached to its title even if Hide removes its tile.
    if matches!(key, "favorite" | "hidden") {
        let Some(t) = app
            .library
            .titles()
            .into_iter()
            .find(|t| Some(&t.key) == app.library.context.as_ref())
        else {
            return Task::none();
        };
        let mark = if key == "hidden" {
            Mark::Hidden
        } else {
            Mark::Favorite
        };
        let showing = mark == Mark::Hidden && app.library.marked(&t, mark);
        let effects = app.library.set_mark(&t, mark);
        if showing && app.library.filter_value("hidden") == "hidden" {
            app.library.set_filter("hidden", "visible")
        }
        app.focus.focus(key.to_owned());
        return Task::batch([run_effects(&app.settings_page.saves, effects), settle(app)]);
    }
    let Some(title) = app.library.context.take() else {
        return Task::none();
    };
    app.route.close_modal();
    if shelf(app).iter().any(|t| t.key == title) {
        app.focus.focus(format!("tile:{title}"));
    } else {
        restore_focus(app)
    }
    match key {
        "details" if app.library.shelf_view => {
            shelf::choose(app, &title);
            return shelf::navigate(app, "down").unwrap_or_else(Task::none);
        }
        "details" => super::open(app, &title),
        "play" => return shelf::press(app, &title, false),
        "download" => {
            if let Some(t) = app.library.titles().iter().find(|t| t.key == title) {
                let id = app.library.games[t.first].key();
                return download::start(app, &id);
            }
        }
        "remove-local" => {
            if let Some(t) = app.library.titles().into_iter().find(|t| t.key == title) {
                let game = &app.library.games[t.first];
                if game.host_id == "local" && game.source == "local" {
                    let question = crate::state::dialogs::Dialog::RemoveLocal {
                        game: game.key(),
                        id: game.id.clone(),
                        name: game.title.clone(),
                    };
                    crate::views::dialogs::app::open(app, question);
                }
            }
        }
        "options" | "maintenance" => {
            let task = shelf::more(app, &title);
            if key == "maintenance" {
                return Task::batch([
                    task,
                    game::update(app, game::Msg::Press("panel:tab:maintenance".into())),
                ]);
            }
            return task;
        }
        _ => {}
    }
    Task::none()
}
/// Opens the menu of the focused cover.
pub fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    if action != MODAL || active(app) {
        return None;
    }
    let title = app.focus.focused.as_deref()?.strip_prefix("tile:")?;
    open(app, title.to_owned());
    Some(Task::none())
}
pub(super) fn title(app: &App) -> String {
    app.library
        .titles()
        .iter()
        .find(|t| Some(&t.key) == app.library.context.as_ref())
        .map(|t| app.library.games[t.first].title.clone())
        .unwrap_or_default()
}
pub fn menu(app: &App) -> Menu {
    let titles = app.library.titles();
    let title = titles
        .iter()
        .find(|t| Some(&t.key) == app.library.context.as_ref());
    // Close game is asked first.
    let asks = title.is_some_and(|t| game::closes(app, &app.library.games[t.first]));
    let items = entries(app).into_iter().map(|(key, label, icon)| Entry {
        key: key.into(),
        label: label.into(),
        icon: Some(icon),
        danger: key == "remove-local",
        opens: match key {
            "play" => asks,
            "download" | "favorite" | "hidden" => false,
            _ => true,
        },
    });
    Menu {
        title: self::title(app),
        items: items.collect(),
        ..Default::default()
    }
}
