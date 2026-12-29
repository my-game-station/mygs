//! `components/JobRow.svelte`: one download job. A flush cover on the left, the title with
//! its version and store, then the bar and one line of figures (state, size, speed and time
//! left), or how it ended; the row's buttons at the end. Every row is one height.
use crate::i18n::{Language, tr};
use crate::state::downloads::{self, Job};
use crate::state::titles;
use crate::tokens::{self, Palette};
use crate::ui::{self, cover::Art, progress};
use iced::widget::{Space, column, container, row, svg, text};
use iced::{Background, Border, Element, Length};

/// What the row shows besides the job itself.
pub struct JobRowView<'a> {
    pub job: Job,
    /// The library game's cached cover; never the job's remote URL.
    pub art: Option<&'a Art>,
    /// The library game's title, when the job carries none.
    pub game_title: Option<String>,
    /// The device it runs on, when that is another one.
    pub device: Option<String>,
    pub now: f64,
    pub language: Language,
    /// How wide the row is.
    pub width: f32,
}

/// The two buttons a row under way can have: one with a single button keeps the place of both,
/// so that the bars end together.
const BUTTONS: f32 = 2. * tokens::JOB_BUTTON_WIDTH + tokens::SPACE_2;
/// The size has a place between the state and the speed with the time left.
const FIGURES: f32 =
    BUTTONS + tokens::JOB_COVER_WIDTH + 3. * tokens::SPACE_5 + tokens::DIALOG_WIDTH;

/// The row's title and version: a tool's or emulator's name, else the job's or game's title.
pub fn title(view: &JobRowView<'_>) -> (String, String) {
    let job = &view.job;
    let named = downloads::extension_job(job).or_else(|| {
        let (kind, version) = downloads::tool_release(job);
        // `toolJobName`: a kind with no plain name keeps the host's title.
        let name = match kind {
            "umu" => tr("UMU launcher"),
            "steamrt2" => "Steam Linux Runtime 2",
            "steamrt3" => "Steam Linux Runtime 3",
            "steamrt4" => "Steam Linux Runtime 4",
            _ => return None,
        };
        Some((name.to_owned(), version.to_owned()))
    });
    if let Some((name, version)) = named.filter(|(n, _)| !n.is_empty()) {
        return (name, version);
    }
    let fallback = if job.kind == "tool_install" {
        tr("Compatibility tool")
    } else {
        tr("Download")
    };
    let title = downloads::row_view(job, view.now)
        .title
        .or_else(|| view.game_title.clone())
        .unwrap_or_else(|| fallback.to_owned());
    (title, String::new())
}

/// A tool's mark and the two colours of its ground, which the card's start rounds.
fn tool_cover(kind: &str) -> (svg::Handle, [iced::Color; 2]) {
    static PROTON: &[u8] = include_bytes!("../../assets/tools/proton.svg");
    static UMU: &[u8] = include_bytes!("../../assets/tools/umu.svg");
    static RUNTIME: &[u8] = include_bytes!("../../assets/tools/runtime.svg");
    let (mark, ground) = match kind {
        "proton" => (PROTON, tokens::PROTON_COVER),
        "umu" => (UMU, tokens::UMU_COVER),
        _ => (RUNTIME, tokens::RUNTIME_COVER),
    };
    (svg::Handle::from_memory(mark), ground)
}

fn cover<'a, M: 'a>(view: &JobRowView<'a>, palette: Palette) -> Element<'a, M> {
    let job = &view.job;
    let tool = job.kind == "tool_install";
    let emulator = job.kind == downloads::EXTENSION_INSTALL;
    let kind = downloads::tool_kind(job).map(tool_cover);
    let ground = match &kind {
        Some((_, ground)) => Some(*ground),
        None => view
            .art
            .is_none()
            .then_some([tokens::COVER_START, tokens::COVER_END]),
    };
    // The corners of the row's start, inside its line.
    let round = tokens::RADIUS_CARD - tokens::LINE;
    let mirrored = crate::i18n::direction(view.language) == crate::i18n::Direction::Rtl;
    let radius = if mirrored {
        iced::border::Radius::default().right(round)
    } else {
        iced::border::Radius::default().left(round)
    };
    let picture: Element<'a, M> = match (view.art, kind) {
        (Some(Art::Image(handle)), _) if !tool && !emulator => ui::start_picture::StartPicture {
            handle: handle.clone(),
            corner: round,
            mirrored,
        }
        .into(),
        (Some(Art::Svg(handle)), _) if !tool && !emulator => container(
            svg(handle.clone())
                .width(tokens::SPACE_12)
                .height(tokens::SPACE_12),
        )
        .center(Length::Fill)
        .into(),
        (_, Some((mark, _))) => svg(mark).width(Length::Fill).height(Length::Fill).into(),
        _ => {
            let icon = if tool {
                "wrench"
            } else if emulator {
                "gamepad-2"
            } else if job.kind == "extension" && view.game_title.is_none() {
                "puzzle"
            } else {
                "download"
            };
            let mark = ui::icon(icon, tokens::TYPE_28, palette.muted);
            container(mark).center(Length::Fill).into()
        }
    };
    let faded = job.state == "cancelled";
    container(picture)
        .width(tokens::JOB_COVER_WIDTH - 4. * tokens::LINE / 3.)
        .height(Length::Fill)
        .clip(true)
        .style(move |_| container::Style {
            border: Border {
                radius,
                ..Default::default()
            },
            background: if let Some([start, end]) = ground {
                Some(
                    iced::gradient::Linear::new(iced::Radians(145_f32.to_radians()))
                        .add_stop(0., start)
                        .add_stop(1., end)
                        .into(),
                )
            } else {
                Some(Background::Color(if faded {
                    palette.raised.scale_alpha(0.6)
                } else {
                    palette.raised
                }))
            },
            ..Default::default()
        })
        .into()
}

const FIGURE_LINE: f32 = tokens::TYPE_14 * 1.65;

fn figure<'a, M: 'a>(
    icon: &str,
    words: String,
    ink: iced::Color,
    palette: Palette,
) -> Element<'a, M> {
    if words.is_empty() {
        return Space::new().into();
    }
    row![
        ui::icon(icon, tokens::TYPE_14, palette.muted),
        text(words)
            .size(tokens::TYPE_14)
            .line_height(iced::Pixels(FIGURE_LINE))
            .wrapping(text::Wrapping::None)
            .color(ink),
    ]
    .spacing(tokens::SPACE_3 / 2.)
    .align_y(iced::Alignment::Center)
    .into()
}

/// The row; `actions` are its buttons, drawn by the screen (it owns their focus).
pub fn job_row<'a, M: 'a>(
    view: JobRowView<'a>,
    actions: Vec<Element<'a, M>>,
    palette: Palette,
) -> Element<'a, M> {
    let job = &view.job;
    let (name, version) = title(&view);
    let rv = downloads::row_view(job, view.now);
    let semantic = crate::accessibility::enabled().then(|| {
        let mut label = format!("{name}: {}", rv.word);
        if !rv.finished
            && let Some(fraction) = rv.fraction
        {
            label.push_str(&format!(", {:.0}%", fraction * 100.));
        }
        crate::accessibility::Spec {
            key: Some(job.key()),
            range: (!rv.finished)
                .then_some(rv.fraction)
                .flatten()
                .map(|f| (f * 100., 0., 100., 1.)),
            ..crate::accessibility::Spec::live(
                accesskit::Role::ProgressIndicator,
                label,
                accesskit::Live::Polite,
            )
        }
    });
    let mut heading = row![ui::line::Line {
        size: tokens::TYPE_16,
        height: tokens::SECTION_HEIGHT,
        font: tokens::TITLE,
        ink: Some(palette.fg),
        ..ui::line::Line::new(name)
    }]
    .spacing(tokens::UTILITY_GAP)
    .align_y(iced::Alignment::Center);
    if !version.is_empty() {
        let version = crate::i18n::isolated(view.language, version);
        heading = heading.push(text(version).size(tokens::TYPE_12).color(palette.muted));
    }
    // An unknown store id shows no label rather than a raw string.
    let icon = titles::source_icon(&job.store);
    if icon != "other" {
        heading = heading.push(
            row![
                ui::cover::source_mark(icon, tokens::TYPE_16),
                text(titles::source_name(&job.store).to_owned())
                    .size(tokens::TYPE_11)
                    .color(palette.muted),
            ]
            .spacing(tokens::CAP_PAD)
            .align_y(iced::Alignment::Center),
        );
    }
    if let Some(device) = &view.device {
        heading = heading.push(
            row![
                ui::icon("monitor-smartphone", tokens::TYPE_14, palette.muted),
                text(crate::i18n::isolated(view.language, device.clone()))
                    .size(tokens::TYPE_11)
                    .shaping(text::Shaping::Advanced)
                    .color(palette.muted),
            ]
            .spacing(tokens::CAP_PAD)
            .align_y(iced::Alignment::Center),
        );
    }
    let body: Element<'a, M> = if rv.finished {
        let done = downloads::finished_parts(view.language, job, view.now);
        let (ink, ground, icon) = match done.outcome {
            "failed" => (
                palette.danger,
                palette.danger.scale_alpha(0.14),
                "circle-alert",
            ),
            "cancelled" => (palette.muted, palette.raised, "ban"),
            _ => (palette.ok, palette.ok.scale_alpha(0.14), "circle-check"),
        };
        let pill = container(
            row![
                ui::icon(icon, tokens::TYPE_14, ink),
                text(done.word)
                    .line_height(text::LineHeight::Relative(1.65))
                    .size(tokens::TYPE_12)
                    .font(tokens::FONT_BOLD)
                    .color(ink),
            ]
            .spacing(tokens::SPACE_3 / 2.)
            .align_y(iced::Alignment::Center),
        )
        .padding(
            iced::Padding::new(tokens::SPACE_1 - tokens::LINE)
                .left(tokens::SPACE_2)
                .right(tokens::UTILITY_GAP),
        )
        .style(move |_| container::Style {
            background: Some(Background::Color(ground)),
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        });
        // The reason gives way first, then the size, then the date.
        let dot = if done.reason.is_empty() { "" } else { " · " };
        let mut kept = format!("{dot}{}", done.when);
        let mut shorter = vec![String::new()];
        if !done.size.is_empty() {
            let both = format!("{dot}{} · {}", done.size, done.when);
            shorter.insert(0, std::mem::replace(&mut kept, both));
        }
        let words = ui::line::Line {
            kept,
            shorter,
            size: tokens::TYPE_12,
            ink: Some(palette.muted),
            ..ui::line::Line::new(done.reason)
        };
        row![pill, words]
            .spacing(tokens::SPACE_3)
            .align_y(iced::Alignment::Center)
            .into()
    } else {
        // "in 2 min" ends a retry's words and stays whole.
        let (word, wait) = rv
            .word
            .rfind(" in ")
            .filter(|at| rv.word[at + 4..].starts_with(|c: char| c.is_ascii_digit()))
            .map_or((&*rv.word, ""), |at| rv.word.split_at(at));
        let state_ink = if rv.attention {
            palette.danger
        } else {
            palette.fg
        };
        let mark: Element<'a, M> = if rv.busy {
            ui::loading::spinner(tokens::TYPE_14, state_ink, 0.)
        } else {
            ui::icon(rv.state_icon, tokens::TYPE_14, state_ink).into()
        };
        let mut state = row![
            mark,
            ui::line::Line {
                height: FIGURE_LINE,
                ink: Some(state_ink),
                kept: wait.to_owned(),
                ..ui::line::Line::new(word)
            },
        ]
        .spacing(tokens::SPACE_3 / 2.)
        .align_y(iced::Alignment::Center);
        if !rv.percent.is_empty() {
            state = state.push(
                text(rv.percent.clone())
                    .line_height(text::LineHeight::Relative(1.65))
                    .size(tokens::TYPE_14)
                    .font(tokens::FONT_SEMIBOLD)
                    .color(palette.muted),
            );
        }
        let speed = figure("gauge", rv.speed.clone(), palette.muted, palette);
        let left = figure("clock", rv.eta.clone(), palette.muted, palette);
        let end = row![speed, left].spacing(tokens::TYPE_14);
        let mut figures = row![container(state).width(Length::Fill)]
            .spacing(tokens::SPACE_4)
            .align_y(iced::Alignment::Center);
        figures = if view.width < FIGURES {
            figures.push(end)
        } else {
            figures
                .push(figure(
                    "hard-drive",
                    rv.size.clone(),
                    palette.muted,
                    palette,
                ))
                .push(container(end).align_right(Length::Fill))
        };
        column![
            progress::bar(rv.fraction, progress::Look::Job, !rv.running, palette),
            figures,
        ]
        .spacing(tokens::UTILITY_GAP)
        .into()
    };
    let main = container(column![heading, body].spacing(tokens::UTILITY_GAP))
        .width(Length::Fill)
        .height(Length::Fill)
        .center_y(Length::Fill)
        .padding([0.0, tokens::SPACE_5]);
    let main = crate::accessibility::mark(main.into(), || {
        semantic.expect("accessibility enabled during construction")
    });
    let buttons = actions
        .into_iter()
        .fold(row![].spacing(tokens::SPACE_2), |r, b| r.push(b))
        .align_y(iced::Alignment::Center);
    container(
        row![
            cover(&view, palette),
            main,
            container(container(buttons).align_right(if rv.finished {
                Length::Shrink
            } else {
                Length::Fixed(BUTTONS)
            }))
            .center_y(Length::Fill)
            .padding(iced::Padding::ZERO.right(tokens::SPACE_5))
        ]
        .height(Length::Fill),
    )
    .padding(tokens::LINE)
    .height(tokens::JOB_ROW_HEIGHT)
    .width(Length::Fill)
    .clip(true)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface)),
        border: Border::default().rounded(tokens::RADIUS_CARD),
        ..Default::default()
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::layout_boxes;
    use crate::tokens::DARK;
    use serde_json::json;

    fn job(over: serde_json::Value) -> Job {
        let mut raw = json!({"id": "j", "kind": "download", "store": "steam", "title": "Portal",
                             "phase": {"state": "running"}, "payload": {}});
        for (k, v) in over.as_object().cloned().unwrap_or_default() {
            raw[k] = v;
        }
        Job::from_value(&raw).expect("well formed")
    }

    #[test]
    fn every_row_is_one_height_running_or_finished() {
        for state in [
            "running",
            "queued",
            "needs_owner",
            "completed",
            "failed",
            "cancelled",
        ] {
            let j = job(json!({"phase": {"state": state}, "progress": {"done": 5, "total": 10}}));
            let view = JobRowView {
                job: j,
                art: None,
                game_title: None,
                device: None,
                now: 0.0,
                language: Language::En,
                width: 0.0,
            };
            let row: Element<'_, ()> = job_row(view, Vec::new(), DARK);
            assert_eq!(
                layout_boxes(row)[0].height,
                tokens::JOB_ROW_HEIGHT,
                "{state}"
            );
        }
    }

    #[test]
    fn a_long_reason_gives_way_before_a_size_or_a_date_is_cut() {
        let long = "The store answered with a long sentence about why this download can't go on, \
            and what to do about it on this device.";
        let shown = |width: f32, raw: serde_json::Value| {
            let view = JobRowView {
                job: job(raw),
                art: None,
                game_title: None,
                device: None,
                now: 1_766_390_400.0,
                language: Language::En,
                width,
            };
            // The buttons of a failed row: Retry and the bin.
            let button = |w: f32| -> Element<'_, ()> { Space::new().width(w).into() };
            let retry = button(tokens::JOB_BUTTON_WIDTH);
            let bin = button(tokens::JOB_ICON_BUTTON_WIDTH);
            let row = job_row(view, vec![retry, bin], DARK);
            ui::line::shown(row, width).pop().unwrap()
        };
        let failed = |status: &str| {
            json!({"phase": {"state": "failed"}, "status": status, "updated": 0,
                   "progress": {"done": 9_019_431_321_u64, "total": 21_474_836_480_u64}})
        };
        // Even the widest window has no room for all of it.
        let long = &*long.repeat(2);
        let size = "8.4 GB of 20 GB";
        for window in [1280., 868., 800.] {
            let line = shown(ui::page::width(window), failed(long));
            assert!(line.starts_with("The store ans"), "{window}: {line}");
            assert!(line.contains('…'), "{window}: {line}");
            assert!(
                line.ends_with(&format!("… · {size} · 1 Jan 1970")),
                "{window}: {line}"
            );
        }
        // Narrower than any window: the size goes whole, then the date.
        for width in (300..700).step_by(7) {
            let line = shown(width as f32, failed(long));
            let figures = line.split_once('…').map_or("", |(_, tail)| tail);
            let whole = [&*format!(" · {size} · 1 Jan 1970"), " · 1 Jan 1970", ""];
            assert!(whole.contains(&figures), "{width}: {line}");
        }
        let waits =
            json!({"phase": {"state": "waiting_retry", "reason": long, "at": 1_766_390_600.0}});
        let line = shown(ui::page::width(800.), waits);
        assert!(
            line.starts_with("Retrying: The") && line.ends_with("… in 4 min"),
            "{line}"
        );
    }

    #[test]
    fn a_row_names_its_tool_its_emulator_or_its_game() {
        let name = |j: &Job, game: Option<&str>| {
            title(&JobRowView {
                job: j.clone(),
                art: None,
                game_title: game.map(str::to_owned),
                device: None,
                now: 0.0,
                language: Language::En,
                width: 0.0,
            })
        };
        let tool = job(json!({"kind": "tool_install", "title": null,
                              "payload": {"release": {"kind": "steamrt3", "version": "3.0.1"}}}));
        assert_eq!(
            name(&tool, None),
            ("Steam Linux Runtime 3".into(), "3.0.1".into())
        );
        let proton = job(json!({"kind": "tool_install", "title": "GE-Proton10-25",
                                "payload": {"release": {"kind": "proton"}}}));
        assert_eq!(
            name(&proton, None),
            ("GE-Proton10-25".into(), String::new())
        );
        // Another device's job says it in its title only.
        for (title, shown) in [
            ("umu 1.4.4", ("UMU launcher", "1.4.4")),
            ("steamrt4 4.0.1", ("Steam Linux Runtime 4", "4.0.1")),
            ("GE-Proton10-25", ("GE-Proton10-25", "")),
        ] {
            let theirs = job(json!({"kind": "tool_install", "title": title}));
            assert_eq!(name(&theirs, None), (shown.0.into(), shown.1.into()));
        }
        let bare_tool = job(json!({"kind": "tool_install", "title": null}));
        assert_eq!(name(&bare_tool, None).0, "Compatibility tool");
        let emulator = job(
            json!({"kind": "extension-install", "title": "KytyPS5 0.7.0",
                                  "payload": {"id": "kytyps5", "version": "0.7.0"}}),
        );
        assert_eq!(name(&emulator, None), ("KytyPS5".into(), "0.7.0".into()));
        let untitled = job(json!({"title": null}));
        assert_eq!(name(&untitled, Some("Hades")).0, "Hades");
        assert_eq!(name(&untitled, None).0, "Download");
    }
}
