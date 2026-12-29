//! Pointer-only cover controls. A remote install always targets the copy in the prompt.
use super::*;
use crate::i18n::tr;
use crate::state::{downloads as jobs, game_page::Hero, titles::Game};
use crate::views::{downloads, game};
use iced::widget::{button, column, stack};

const SIZE: f32 = 34.;
/// Starts it here, or asks before another device downloads it. While it downloads: Pause,
/// Resume or Retry.
pub(super) fn start(app: &mut App, key: &str) -> Task<Message> {
    let mut games = app.library.games.iter();
    let Some(game) = games.find(|g| g.key() == key && !g.installed()) else {
        return Task::none();
    };
    if !app.route.modal.is_empty() {
        return Task::none();
    }
    let toggle = |hero| match hero {
        Hero::Job { key, .. } => Some(key),
        _ => None,
    };
    let heroes = game::download::heroes(app, game, 1);
    match heroes.into_iter().find_map(toggle) {
        Some(toggle) => downloads::confirm(app, &toggle).unwrap_or_else(Task::none),
        None => game::act(app, key),
    }
}
// jobs.ts coverStatus. A step label hides the number text; the bar and sweep keep it.
pub(crate) fn cover_status(j: &jobs::Job) -> (String, Option<u32>, bool) {
    let step = j.step().or_else(|| {
        (j.kind == "uninstall" && !j.finished() && j.state != "needs_owner")
            .then_some(tr("Uninstalling"))
    });
    let label = match (step, j.state.as_str()) {
        (Some(word), _) => word.to_owned(),
        (_, "needs_owner") => tr("Needs you").into(),
        (_, "waiting_retry") => tr("Retrying").into(),
        (_, "paused_by_user" | "paused_while_playing") => tr("Paused").into(),
        _ => jobs::state_text(j, 0.),
    };
    let percent = if matches!(j.state.as_str(), "queued" | "waiting_retry") {
        None
    } else {
        jobs::progress_fraction(&j.progress).map(|f| (f * 100.).round() as u32)
    };
    (label, percent, step.is_some())
}
/// The game's download job the cover and the game page show (`downloadLookup`): an
/// unfinished one first, else the newest.
pub(crate) fn job_for<'a>(app: &'a App, g: &Game) -> Option<&'a jobs::Job> {
    if !app.library.downloading.contains(&g.key()) {
        return app.game.asked_for(&g.key());
    }
    app.downloads
        .local
        .jobs
        .iter()
        .chain(&app.downloads.remote)
        .filter(|j| {
            jobs::job_category(j) != "background"
                && downloads::names(app, j, g)
                && downloads::game_of(app, j).is_some_and(|found| found.key() == g.key())
        })
        .max_by(|a, b| {
            (!a.finished())
                .cmp(&(!b.finished()))
                .then(a.updated.total_cmp(&b.updated))
        })
}
/// The cover's clock or busy shade for the game's job (`--p` is the badge's percent, or 0).
pub(super) fn tile_progress(g: &Game, j: &jobs::Job) -> ui::tile::TileProgress {
    let (_, percent, _) = cover_status(j);
    ui::tile::TileProgress {
        fraction: percent.map_or(0., |n| n as f32 / 100.),
        clock: !g.installed() && jobs::job_category(j) == "downloads",
        held: matches!(jobs::tone(j), jobs::Tone::Paused | jobs::Tone::Failed),
    }
}
/// The job as the Shelf's status: its word, how far it is, and its tone.
pub(super) fn chip<'a>(j: &jobs::Job, p: tokens::Palette) -> Element<'a, Message> {
    let (mut words, percent, busy) = cover_status(j);
    if let Some(n) = percent.filter(|_| !busy) {
        words = format!("{words} {n}%");
    }
    let ink = match jobs::tone(j) {
        jobs::Tone::Paused => p.muted,
        jobs::Tone::Failed => p.danger,
        _ => p.info,
    };
    game::hero::chip(words, "download", ink)
}
pub(super) fn overlay<'a>(
    app: &'a App,
    g: &Game,
    job: Option<&jobs::Job>,
    w: f32,
    tile: Element<'a, Message>,
) -> Element<'a, Message> {
    let p = tokens::DARK;
    let mut layers = stack![tile];
    if let Some(j) = job {
        let clock = !g.installed() && jobs::job_category(j) == "downloads";
        let (label, percent, busy) = cover_status(j);
        let semantic =
            crate::accessibility::enabled().then(|| (j.key(), format!("{}: {label}", g.title)));
        let mut line = row![]
            .spacing(tokens::SPACE_1)
            .align_y(iced::Alignment::Center);
        if busy {
            line = line.push(ui::loading::spinner(tokens::TYPE_12, p.fg, 0.));
        }
        let tone = jobs::tone(j);
        let ink = if tone == jobs::Tone::Failed {
            p.danger
        } else if clock {
            p.fg
        } else {
            p.muted
        };
        line = line.push(shadowed(
            |ink| {
                text(label.clone())
                    .size(if clock {
                        tokens::TYPE_12
                    } else {
                        tokens::TYPE_11
                    })
                    .font(tokens::face(750))
                    .color(ink)
            },
            ink,
            clock,
        ));
        let mut body = column![].align_x(iced::Alignment::Center);
        if let Some(n) = percent.filter(|_| !busy) {
            body = body.push(shadowed(
                |ink| {
                    text(format!("{n}%"))
                        .size(if clock {
                            tokens::TYPE_28
                        } else {
                            tokens::TYPE_20
                        })
                        .font(if clock {
                            tokens::DISPLAY
                        } else {
                            tokens::TITLE
                        })
                        .color(ink)
                },
                p.fg,
                clock,
            ));
        }
        let badge = container(body.push(line))
            .padding(if clock {
                [0., 0.]
            } else {
                [tokens::SPACE_2, tokens::TYPE_14]
            })
            .style(move |_| container::Style {
                background: (!clock).then(|| p.bg.scale_alpha(0.72).into()),
                border: iced::Border {
                    radius: tokens::RADIUS_CARD.into(),
                    ..Default::default()
                },
                ..Default::default()
            });
        let badge = container(badge)
            .center_x(w)
            .center_y(w / tokens::TILE_ASPECT * if clock { 1. } else { 0.88 });
        layers = if let Some((key, label)) = semantic {
            layers.push(crate::accessibility::progress(
                badge,
                &key,
                || label,
                percent.map(|n| f64::from(n) / 100.),
            ))
        } else {
            layers.push(badge)
        };
        if !clock {
            // `.cover-bar`: along the top edge, muted while paused, red when it failed.
            let fill = match tone {
                jobs::Tone::Paused => p.muted,
                jobs::Tone::Failed => p.danger,
                _ => p.accent,
            };
            layers = layers.push(
                container(ui::progress::toned(
                    percent.map(|n| f64::from(n) / 100.),
                    tone != jobs::Tone::Running,
                    fill,
                    tokens::PROGRESS_HEIGHT,
                    0.,
                    tokens::COVER_GLIDE,
                ))
                .width(w),
            );
        }
    }
    if app.library.shelf_view {
        return layers.into();
    }
    let action = if let Some(job) = job {
        jobs::job_actions(job).toggle.map(|action| {
            let icon = match action {
                "pause" => "pause",
                "retry" => "rotate-cw",
                _ => "play",
            };
            (
                icon,
                Message::Downloads(downloads::Msg::Press(format!("job:{}:{action}", job.key()))),
            )
        })
    } else if g.online && app.game.caps(g).download {
        Some((
            game::fetch_words(g).1,
            Message::Library(Msg::Download(g.key())),
        ))
    } else {
        None
    };
    if let Some((icon, press)) = action {
        let control = crate::accessibility::button(
            container(ui::icon(icon, tokens::ICON, p.bg)).center(SIZE),
        )
        .name(|| {
            match icon {
                "play" => tr("Play"),
                "pause" => tr("Pause download"),
                "x" | "square" => tr("Cancel download"),
                "user-round" => tr("Sign in"),
                _ => tr("Download"),
            }
            .into()
        })
        .padding(0)
        .on_press(press)
        .style(move |_, status| button::Style {
            background: Some(
                if status == button::Status::Hovered {
                    p.accent
                } else {
                    p.fg
                }
                .into(),
            ),
            border: iced::Border {
                radius: tokens::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        });
        layers = layers.push(
            container(control)
                .align_right(w - tokens::UTILITY_GAP)
                .align_bottom(w / tokens::TILE_ASPECT - tokens::STATUS_GAP),
        );
    }
    layers.into()
}
/// The clock badge's `text-shadow`: a dark copy one pixel lower, under the text.
fn shadowed<'a>(
    make: impl Fn(iced::Color) -> iced::widget::Text<'a>,
    ink: iced::Color,
    clock: bool,
) -> Element<'a, Message> {
    if !clock {
        return make(ink).into();
    }
    stack![
        container(make(tokens::BADGE_TEXT_SHADOW)).padding(iced::Padding::ZERO.top(tokens::LINE)),
        make(ink)
    ]
    .into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cover_steps_hide_the_number_but_keep_the_percent() {
        let mut j=jobs::Job::from_value(&json!({"id":"a","phase":{"state":"running"},"step":"Signing in","progress":{"fraction":0.25}})).unwrap();
        assert_eq!(cover_status(&j), ("Signing in".into(), Some(25), true));
        j.step = None;
        assert_eq!(cover_status(&j), ("Downloading".into(), Some(25), false));
        j.state = "queued".into();
        assert_eq!(cover_status(&j), ("Queued".into(), None, false));
        j.kind = "uninstall".into();
        assert_eq!(cover_status(&j), ("Uninstalling".into(), None, true));
    }
    #[test]
    fn a_cover_asks_the_game_page_s_question_and_back_returns_to_the_cover() {
        let mut app = App::default();
        let mut g = Game {
            id: "s:7".into(),
            host_id: "peer".into(),
            title: "Title".into(),
            source: "s".into(),
            online: true,
            raw: json!({"installed":false,"store":"shop"}),
        };
        app.library.games.push(g.clone());
        app.focus.focus("tile:peer:s:7");
        let press = || Message::Library(Msg::Download("peer:s:7".into()));
        let _ = app.update(press());
        assert!(
            app.route.modal.is_empty(),
            "the host does not say it downloads"
        );
        g.raw["install_capabilities"] = json!(["install"]);
        *app.library.games = vec![g];
        let _ = app.update(press());
        assert_eq!(app.route.modal, "download-prompt");
        assert_eq!(app.focus.focused.as_deref(), Some("dialog:download"));
        let _ = app.update(Message::Pad("back", "xbox"));
        assert!(app.route.modal.is_empty());
        assert_eq!(app.focus.focused.as_deref(), Some("tile:peer:s:7"));
    }
}
