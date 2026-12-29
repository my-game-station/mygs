use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::game_page::setup::{Phase, line};
use crate::views::settings::accounts;
use iced::widget::column;

pub(super) const MODAL: &str = "game-setup";
#[derive(Debug, Clone)]
pub enum Event {
    Poll(u64),
    Step(u64, Result<Value, Value>),
    Checked(u64, Result<Value, Value>),
}
fn message(e: Event) -> Message {
    Message::Game(Msg::Setup(e))
}
fn connected(app: &App, store: &str) -> bool {
    app.accounts
        .stores
        .accounts
        .get(store)
        .is_some_and(|a| a["state"] == "connected")
}
pub(super) fn press(app: &mut App, key: &str) -> Task<Message> {
    if app.game.setup.phase != Phase::Confirm {
        return Task::none();
    }
    app.route.modal.clear();
    app.route.focus_before = None;
    app.focus.focus("game:play");
    if key != "setup:confirm" {
        app.game.setup.cancel();
        return Task::none();
    }
    app.game.setup.phase = Phase::Running;
    drive(app)
}

pub(super) fn signed_in(app: &mut App) -> Task<Message> {
    if app.game.setup.phase != Phase::SignIn || !app.route.modal.is_empty() {
        return Task::none();
    }
    if !app
        .game
        .setup
        .current()
        .and_then(|s| s["store"].as_str())
        .is_some_and(|id| connected(app, id))
    {
        app.game.setup.cancel();
        app.focus.focus("game:play");
        return Task::none();
    }
    app.game.setup.phase = Phase::Running;
    app.game.setup.advance();
    drive(app)
}
fn drive(app: &mut App) -> Task<Message> {
    let generation = app.game.setup.generation;
    loop {
        let Some(step) = app.game.setup.current() else {
            app.game.setup.phase = Phase::Checking;
            let payload = json!({"gameId":app.game.setup.id,"hostId":"local"});
            return Task::perform(bridge::call("launch.check", payload), move |reply| {
                message(Event::Checked(generation, reply))
            });
        };
        if let Some(args) = app.game.setup.payload() {
            return Task::perform(bridge::call("setup.step", args), move |reply| {
                message(Event::Step(generation, reply))
            });
        }
        if step["kind"] == "sign_in"
            && let Some(id) = step["store"].as_str()
        {
            if connected(app, id) {
                app.game.setup.advance();
                continue;
            }
            let store = id.to_owned();
            app.game.setup.phase = Phase::SignIn;
            return accounts::sign_in_to(app, &store);
        }
        app.game
            .setup
            .failed(&json!({"message": tr("Setup unavailable")}));
        return Task::none();
    }
}

pub(super) fn update(app: &mut App, event: Event) -> Task<Message> {
    let generation = match event {
        Event::Poll(g) | Event::Step(g, _) | Event::Checked(g, _) => g,
    };
    if generation != app.game.setup.generation || !app.game.setup.active() {
        return Task::none();
    }
    match event {
        Event::Step(_, Err(error)) | Event::Checked(_, Err(error)) => {
            app.game.setup.failed(&error);
            Task::none()
        }
        Event::Poll(_) => drive(app),
        Event::Step(_, Ok(reply)) => {
            if reply["ok"] == false || reply["error"].is_string() {
                app.game
                    .setup
                    .failed(&json!({"message":reply["error"],"code":reply["code"]}));
                return Task::none();
            }
            app.game.setup.polled(&reply);
            if reply["done"] == true {
                return drive(app);
            }
            Task::perform(
                async { tokio::time::sleep(Duration::from_secs(1)).await },
                move |_| message(Event::Poll(generation)),
            )
        }
        Event::Checked(_, Ok(reply)) => {
            let id = app.game.setup.id.clone();
            if current(app).is_none_or(|g| g.id != id || g.host_id != "local") {
                app.game.setup.cancel();
                return Task::none();
            }
            let ready = reply["ready"] != false && reply["ok"] != false;
            app.game.reply(Then::Check(id), Ok(reply));
            if !ready || !app.game.setup.steps.is_empty() {
                return Task::none();
            }
            play(app, None)
        }
    }
}
pub(super) fn sheet(app: &App) -> Sheet {
    let steps = app.game.setup.steps.iter();
    let go = choice("confirm", tr("Set up and play"));
    Sheet {
        title: tr("Set up and play?").into(),
        body: steps.map(|step| Part::Line(line(step))).collect(),
        answers: answers(choice("cancel", tr("Cancel")), None, Some(go)),
        prefix: "setup:",
        ..Default::default()
    }
}
pub(super) fn status(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    let s = &app.game.setup;
    if let Some(error) = &s.error {
        return Some(problem(error, tokens::TYPE_14, p));
    }
    if !s.active() {
        return None;
    }
    let step = s.current()?;
    let mut heading = row![]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    if let Some(progress) = s.progress {
        heading = heading.push(
            text(format!("{:.0}%", progress * 100.))
                .font(tokens::DISPLAY)
                .size(tokens::TYPE_28)
                .line_height(iced::Pixels(tokens::TYPE_28))
                .color(p.fg),
        );
    }
    Some(
        container(
            column![
                heading.push(
                    text(match s.held {
                        Some(why) =>
                            format!("{} · {why}", step["label"].as_str().unwrap_or_default()),
                        None => step["label"].as_str().unwrap_or_default().to_owned(),
                    })
                    .size(tokens::TYPE_14)
                    .font(tokens::face(750))
                    .color(p.fg)
                ),
                crate::accessibility::progress(
                    ui::progress::bar(
                        s.progress.filter(|_| s.held.is_none()),
                        ui::progress::Look::Bar,
                        s.held.is_some(),
                        p,
                    ),
                    "game-setup",
                    || format!(
                        "{}: {}",
                        step["label"].as_str().unwrap_or(tr("Preparing game")),
                        tr_with(
                            "Step {n} of {all}",
                            &[("n", &(s.index + 1)), ("all", &s.steps.len())]
                        )
                    ),
                    s.progress,
                ),
                text(tr_with(
                    "Step {n} of {all}",
                    &[("n", &(s.index + 1)), ("all", &s.steps.len())]
                ))
                .size(tokens::TYPE_12)
                .color(p.muted)
            ]
            .spacing(tokens::SPACE_2),
        )
        .max_width(tokens::DIALOG_WIDTH + tokens::SPACE_10)
        .into(),
    )
}
