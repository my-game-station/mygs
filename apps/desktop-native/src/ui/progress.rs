//! Bars: `ui/Progress.svelte` (a thin bar; the `job` look is a download row's),
//! `ui/JobProgress.svelte` (a job's state on one line with its bar under it) and
//! `ui/Gauge.svelte` (a live measure from 0 to 1, such as a drive's used space). None of
//! them takes focus.
use crate::i18n::Language;
use crate::state::downloads::{self, Job};
use crate::tokens::{self, Palette};
use iced::widget::{Space, column, container, row, text};
use iced::{Background, Border, Color, Element, Length};

/// The bar's look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Bar,
    Job,
}

fn track<'a, M: 'a>(
    fill: f32,
    ground: Color,
    ink: Color,
    girth: f32,
    radius: f32,
    glide: Option<std::time::Duration>,
    runs: bool,
) -> Element<'a, M> {
    let body = container(Space::new())
        .width(Length::Fill)
        .height(girth)
        .style(move |_| container::Style {
            background: Some(Background::Color(ground)),
            border: Border {
                radius: radius.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    super::motion::layer(
        body,
        super::motion::Effect::Progress {
            fill,
            ink,
            radius,
            glide,
            runs,
        },
    )
}

/// `value` from 0 to 1. Without one a short piece runs along the track, or it is empty while
/// its job is not running (`idle`).
pub fn bar<'a, M: 'a>(
    value: Option<f64>,
    look: Look,
    idle: bool,
    palette: Palette,
) -> Element<'a, M> {
    let (girth, radius, ground) = match look {
        Look::Bar => (tokens::PROGRESS_HEIGHT, tokens::RADIUS_ROUND, palette.track),
        Look::Job => (
            tokens::JOB_BAR_HEIGHT,
            tokens::RADIUS_CONTROL,
            palette.raised,
        ),
    };
    let value = value.filter(|v| v.is_finite());
    track(
        value.map_or(0.0, |v| v.clamp(0.0, 1.0) as f32),
        ground,
        palette.accent,
        girth,
        radius,
        (look == Look::Job).then_some(tokens::MOTION_GLIDE),
        value.is_none() && !idle,
    )
}

/// A job's bar on the light track of a cover (`.cover-bar`) or the game page
/// (`.hero-download`), in the job's tone, gliding linearly from one read to the next.
/// Without a value it is as `bar`.
pub fn toned<'a, M: 'a>(
    value: Option<f64>,
    idle: bool,
    ink: Color,
    girth: f32,
    radius: f32,
    glide: std::time::Duration,
) -> Element<'a, M> {
    let value = value.filter(|v| v.is_finite());
    track(
        value.map_or(0.0, |v| v.clamp(0.0, 1.0) as f32),
        tokens::COVER_TRACK,
        ink,
        girth,
        radius,
        value.map(|_| glide),
        value.is_none() && !idle,
    )
}

/// `JobProgress`: a job on one row (its state and size, or how it ended), the bar under it
/// while it has not finished. `now` is epoch seconds.
pub fn job_progress<'a, M: 'a>(
    label: String,
    job: &Job,
    now: f64,
    palette: Palette,
) -> Element<'a, M> {
    let view = downloads::row_view(job, now);
    let detail = if view.finished {
        downloads::finished_parts(Language::En, job, now).detail()
    } else {
        view.size.clone()
    };
    let words = [view.word.clone(), detail]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let mut body = column![
        row![
            text(label).size(tokens::TYPE_14).color(palette.fg),
            Space::new().width(Length::Fill),
            text(words).size(tokens::TYPE_14).color(palette.muted),
        ]
        .spacing(tokens::SPACE_3)
    ]
    .spacing(tokens::SPACE_2)
    .padding([tokens::SPACE_2, tokens::SPACE_3]);
    if !view.finished {
        body = body.push(bar(view.fraction, Look::Bar, !view.running, palette));
    }
    body.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::layout_boxes;
    use crate::tokens::DARK;
    use serde_json::json;

    #[test]
    fn bars_keep_their_girth_with_or_without_a_value() {
        for value in [None, Some(0.0), Some(0.5), Some(2.0)] {
            for idle in [false, true] {
                let job: Element<'static, ()> = bar(value, Look::Job, idle, DARK);
                assert_eq!(layout_boxes(job)[0].height, tokens::JOB_BAR_HEIGHT);
                let thin: Element<'static, ()> = bar(value, Look::Bar, idle, DARK);
                assert_eq!(layout_boxes(thin)[0].height, tokens::PROGRESS_HEIGHT);
            }
        }
    }

    #[test]
    fn a_finished_job_drops_its_bar() {
        let job = |state: &str| {
            Job::from_value(
                &json!({"id": "j", "kind": "download", "phase": {"state": state},
                                    "progress": {"done": 1, "total": 4}}),
            )
            .expect("well formed")
        };
        let bars = |e: Element<'static, ()>| {
            layout_boxes(e)
                .iter()
                .filter(|b| b.height == tokens::PROGRESS_HEIGHT)
                .count()
        };
        assert_eq!(
            bars(job_progress("Portal".into(), &job("running"), 0.0, DARK)),
            1
        );
        assert_eq!(
            bars(job_progress("Portal".into(), &job("completed"), 0.0, DARK)),
            0
        );
    }
}
