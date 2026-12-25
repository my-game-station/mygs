use super::*;
use iced::widget::column;
pub(super) fn play_status<'a>(app: &'a App, game: &Game, palette: Palette) -> Element<'a, Message> {
    let mut lines = column![].spacing(tokens::SPACE_1);
    if let Some(launch) = app.game.launch.as_ref().filter(|l| l.game == game.key()) {
        // Reduced motion shows the host's step without the walk to it.
        let told = launch.caught_up();
        let launch = if app.reduced_motion() { &told } else { launch };
        let steps = launch::steps(launch);
        if !steps.is_empty() {
            lines = lines.push(steps.into_iter().fold(
                row![].spacing(tokens::SPACE_1),
                |bar, (_, step)| {
                    bar.push(ui::motion::animate(
                        Space::new()
                            .width(tokens::STEP_WIDTH)
                            .height(tokens::STEP_HEIGHT),
                        ui::motion::Effect::Step {
                            ground: palette.fg.scale_alpha(tokens::STEP_AHEAD),
                            // White and still while it is the current one, as on the TV and phone.
                            ink: if step == Step::Current {
                                palette.fg
                            } else {
                                palette.accent
                            },
                        },
                        step != Step::Later,
                        false,
                        iced::Color::TRANSPARENT,
                    ))
                },
            ));
        }
        let (line, detail) = launch::status_line(launch);
        let announcement = crate::accessibility::enabled()
            .then(|| format!("{}: {}", game.title, launch::status_line(&told).0));
        lines = lines.push(crate::accessibility::mark(
            text(line).size(tokens::TYPE_12).color(palette.muted).into(),
            || crate::accessibility::Spec {
                key: Some("launch-status".into()),
                ..crate::accessibility::Spec::live(
                    accesskit::Role::Status,
                    announcement.unwrap_or_default(),
                    accesskit::Live::Polite,
                )
            },
        ));
        if let Some(detail) = detail {
            lines = lines.push(text(detail).size(tokens::TYPE_12).color(palette.muted));
        }
        if let Some(choice) = &launch.choice {
            let line = |key, ink| {
                let words = crate::i18n::t(app.language, key);
                let line = text(ui::words(&words))
                    .size(tokens::TYPE_12)
                    .shaping(text::Shaping::Advanced)
                    .color(ink);
                (line, words)
            };
            if choice.backed_up {
                lines = lines.push(line("game.otherSideBackedUp", palette.muted).0);
            }
            if choice.backup_failed {
                let (line, words) = line("game.backupFailed", palette.warn);
                lines = lines.push(crate::accessibility::alert(line, || words));
            }
            // As high as its lines, which may be more than the two that room is kept for.
            return container(lines)
                .padding(iced::Padding::ZERO.top(tokens::SPACE_3))
                .into();
        }
    }
    container(lines).height(tokens::PLAY_STATUS_HEIGHT).into()
}

/// The game's open question, on the status line under the buttons.
pub(super) fn question<'a>(app: &'a App, game: &Game, p: Palette) -> Option<Element<'a, Message>> {
    let title = &app.asks.about(&game.key())?.question.title;
    let answer = ui::button::action(
        crate::i18n::t(app.language, "ask.answer"),
        None,
        Look::Text,
        lit(app, QUESTION),
        p,
        Some(press_msg(QUESTION)),
    );
    let title = text(ui::words(title))
        .size(tokens::TYPE_12)
        .shaping(text::Shaping::Advanced)
        .color(p.muted);
    Some(
        row![title, hot(answer, QUESTION)]
            .spacing(tokens::SPACE_3)
            .align_y(iced::Alignment::Center)
            .height(tokens::PLAY_STATUS_HEIGHT)
            .into(),
    )
}

pub(super) fn record_group<'a>(
    app: &'a App,
    game: &Game,
    palette: Palette,
) -> Option<Element<'a, Message>> {
    let view = app.game.records.get(&game.key())?;
    let record = view.record.as_ref()?;
    let secs = record["total_secs"].as_f64().unwrap_or_default();
    let seeded = record["seeded_secs"].as_f64().filter(|s| *s > 0.0);
    let last = record["last_played"].as_f64().filter(|at| *at > 0.0);
    let now = app.game.record_now.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64())
    });
    let lang = app.language;
    let t = |key| crate::i18n::t(lang, key);
    let busy = app.game.busy;
    let read_only = |label: String, value: String, help: Option<String>| {
        Row {
            note: help.map(|help| ui::row::note(help, palette.muted)),
            ..Row::new(label, End::value(value), false)
        }
        .view(palette, None::<Message>)
    };
    let choice = |key: &str, label: String, value: String| {
        let lit = app.focus.focused.as_deref() == Some(key);
        let row = Row {
            busy,
            ..Row::new(label, End::opens(value), lit)
        };
        let row = row.view(palette, (!busy).then(|| press_msg(key)));
        hot(row, key)
    };
    let mut rows = vec![
        read_only(
            t("play.time"),
            play_record::play_time(secs),
            seeded.map(|s| {
                crate::i18n::t_with(lang, "play.seeded", &[("time", &play_record::play_time(s))])
            }),
        ),
        read_only(
            t("play.lastPlayed"),
            last.map_or_else(|| t("play.never"), |at| play_record::ago(lang, at, now)),
            None,
        ),
        choice(
            "record:status",
            t("play.status"),
            play_record::status_name(record["status"].as_str()).into(),
        ),
        choice(
            "record:rating",
            t("play.rating"),
            play_record::rating_name(record["rating"].as_u64()),
        ),
    ];
    if game.host_id == "local" && game.running() {
        rows.push(hot(
            Row {
                busy,
                ..Row::new(
                    t("play.screenshot"),
                    End::value(""),
                    lit(app, "record:screenshot"),
                )
            }
            .view(palette, (!busy).then(|| press_msg("record:screenshot"))),
            "record:screenshot",
        ));
    }
    let shots: Vec<Element<'a, Message>> = play_record::newest_shots(record, 6)
        .into_iter()
        .filter_map(|shot| match Art::from_data_url(view.shots.get(&shot.id)?) {
            Some(Art::Image(handle)) => {
                // CSS uses the decoded aspect ratio, even when the host
                // supplied placeholder dimensions before the image loaded.
                let ratio = match &handle {
                    image::Handle::Rgba { width, height, .. } => {
                        *width as f32 / (*height).max(1) as f32
                    }
                    _ => (shot.width / shot.height.max(1.)).max(0.1) as f32,
                };
                let width = tokens::SHOT_HEIGHT * ratio;
                Some(
                    image(handle)
                        .width(width)
                        .content_fit(ContentFit::Cover)
                        .border_radius(tokens::art_corner(width, tokens::SHOT_HEIGHT))
                        .height(tokens::SHOT_HEIGHT)
                        .into(),
                )
            }
            _ => None,
        })
        .collect();
    if !shots.is_empty() {
        rows.push(
            container(row(shots).spacing(tokens::SPACE_2))
                .padding(iced::Padding::default().top(tokens::SPACE_1))
                .into(),
        );
    }
    Some(
        container(group(t("play.title"), rows, palette))
            .padding(iced::Padding::default().top(tokens::SPACE_1))
            .into(),
    )
}
