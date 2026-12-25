//! Library editing commands reached from About on a local copy.
use super::*;
use crate::i18n::tr;
use crate::state::{
    add_game::{Form, Mode},
    dialogs::{Choice, answers, choice},
    game_panel::Tab,
};
use crate::views::game;
use iced::widget::{Space, column};
use ui::dialog::{Hold, Window};
fn modes(app: &App) -> Vec<Mode> {
    if !app.route.modal.is_empty() || app.panel.as_ref().is_none_or(|p| p.tab != Tab::About) {
        return vec![];
    }
    let Some(g) = game::current(app).filter(|g| g.host_id == "local") else {
        return vec![];
    };
    let mut list = vec![Mode::Identify, Mode::Art];
    if g.source == "local" {
        list.push(Mode::Edit)
    }
    list
}
pub fn actions(app: &App) -> Option<Element<'_, Message>> {
    let list = modes(app);
    if list.is_empty() {
        return None;
    }
    let p = tokens::DARK;
    let buttons = column(list.into_iter().map(|mode| {
        ui::button::plain(
            mode.heading().into(),
            Some("chevron-right"),
            false,
            lit(app, mode.key()),
            p,
            Message::Library(Msg::Edit(mode)),
        )
    }))
    .spacing(tokens::SPACE_2);
    Some(
        container(row![Space::new().width(Length::Fill), buttons])
            .align_bottom(Length::Fill)
            .padding(tokens::SPACE_6)
            .into(),
    )
}
pub fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    let modes = modes(app);
    if modes.is_empty() {
        return None;
    }
    let key = app.focus.focused.as_deref()?;
    if key == Tab::About.key() && action == "right" {
        app.focus.focus(modes[0].key());
        return Some(Task::none());
    }
    let i = modes.iter().position(|m| m.key() == key)?;
    match action {
        "confirm" => return Some(open(app, modes[i])),
        "left" => app.focus.focus(Tab::About.key()),
        "up" => app.focus.focus(modes[i.saturating_sub(1)].key()),
        "down" => app.focus.focus(modes[(i + 1).min(modes.len() - 1)].key()),
        _ => return None,
    }
    Some(Task::none())
}
pub(super) fn open(app: &mut App, mode: Mode) -> Task<Message> {
    if !modes(app).contains(&mode) {
        return Task::none();
    }
    let Some(g) = game::current(app) else {
        return Task::none();
    };
    let form = Form {
        mode,
        serial: app.library.add.serial,
        step: mode.first(),
        id: Some(g.id.clone()),
        opened: g.title.clone(),
        title: g.title.clone(),
        manual: g.raw["matched"] == "manual",
        ..Default::default()
    };
    app.route.open_modal(add::MODAL, Some(mode.key().into()));
    app.covers.offered.clear();
    app.library.add = form;
    let f = &mut app.library.add;
    app.focus.focus("add-next");
    match mode {
        Mode::Identify => add::search(f),
        Mode::Art => add::request(f, "identity.art", f.art_payload()),
        _ => add::request(f, "local.list", json!({})),
    }
}
/// The answers of "Reset to automatic?".
pub(super) fn resets() -> Vec<Choice> {
    let yes = choice("reset-yes", tr("Reset"));
    answers(choice("reset-cancel", tr("Cancel")), Some(yes), None)
}
pub(super) fn reset_view(app: &App) -> Element<'_, Message> {
    Window {
        title: tr("Reset to automatic?").into(),
        icon: None,
        body: None,
        error: None,
        answers: resets(),
        prefix: "",
        close: add::click("reset-cancel"),
        focus: app.shown_focus(),
        hold: Hold::Free,
        shown: true,
        kind: Default::default(),
        size: app.window_size,
    }
    .view(add::click)
}
