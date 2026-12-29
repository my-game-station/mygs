//! The game's download on its page (`.hero-download` in `GameHero.svelte`): the cover's percent
//! and state, a bar in the job's tone and the detail a cover has no room for. Its Pause,
//! Resume, Retry and Cancel are hero actions (`HeroActions.svelte`).
use super::*;
use crate::state::downloads::{self as jobs, Job, Tone};
use crate::views::library::download::{cover_status, job_for};
use iced::widget::column;

/// The game's download job when the Downloads page lists it (`listedJob`), or this host's
/// setup of the game while it runs, or failed and the game still waits for it.
pub(crate) fn listed<'a>(app: &'a App, game: &Game) -> Option<&'a Job> {
    job_for(app, game).filter(|j| app.game.shows_job(game, j))
}

/// The hero actions with the listed download's controls.
pub(crate) fn heroes(app: &App, game: &Game, variants: usize) -> Vec<Hero> {
    app.game.hero_for(game, variants, listed(app, game))
}

/// `jobDetail`: why it waits or failed, its size, and its speed and time left while it runs.
fn detail(j: &Job) -> String {
    let running = j.state == "running";
    let reason = match j.state.as_str() {
        "needs_owner" => crate::state::notices::without_paths(&j.fix).to_owned(),
        "failed" => match jobs::refused(j, crate::i18n::current()) {
            Some(words) => words,
            None if j.status == "Failed" => String::new(),
            None => crate::state::notices::without_paths(&j.status).to_owned(),
        },
        _ => String::new(),
    };
    [
        reason,
        jobs::quantity_text(j),
        if running {
            jobs::format_speed(j.progress.bytes_per_second)
        } else {
            String::new()
        },
        if running {
            jobs::format_eta(j.progress.eta_seconds)
        } else {
            String::new()
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

pub(super) fn status<'a>(app: &'a App, game: &Game, p: Palette) -> Option<Element<'a, Message>> {
    let j = listed(app, game)?;
    let (label, percent, busy) = cover_status(j);
    let tone = jobs::tone(j);
    let mut top = row![]
        .spacing(tokens::SPACE_2 + tokens::LINE * 2.)
        .align_y(iced::Alignment::End);
    if let Some(n) = percent.filter(|_| !busy) {
        top = top.push(
            text(format!("{n}%"))
                .size(tokens::TYPE_28)
                .font(tokens::DISPLAY)
                .line_height(iced::Pixels(tokens::TYPE_28))
                .color(p.fg),
        );
    }
    let mut step = row![]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    if busy {
        step = step.push(ui::loading::spinner(tokens::TYPE_14, p.fg, 0.));
    }
    step = step.push(
        text(label.clone())
            .size(tokens::TYPE_14)
            .font(tokens::face(750))
            .color(if tone == Tone::Failed { p.danger } else { p.fg }),
    );
    top = top.push(step);
    let fill = match tone {
        Tone::Paused => p.muted,
        Tone::Failed => p.danger,
        _ => p.accent,
    };
    let mut block = column![
        top,
        ui::progress::toned(
            percent
                .filter(|_| tone != Tone::Queued)
                .map(|n| f64::from(n) / 100.),
            tone != Tone::Running,
            fill,
            tokens::JOB_BAR_HEIGHT,
            tokens::RADIUS_ROUND,
            tokens::MOTION_GLIDE,
        )
    ]
    .spacing(tokens::SPACE_2)
    .max_width(tokens::HERO_DOWNLOAD_WIDTH);
    let words = detail(j);
    if !words.is_empty() {
        block = block.push(text(words).size(tokens::TYPE_12).color(p.muted));
    }
    let semantic = format!("{}: {label}", game.title);
    Some(crate::accessibility::progress(
        block,
        &format!("{}:page", j.key()),
        || semantic,
        percent.map(|n| f64::from(n) / 100.),
    ))
}

/// Keeps focus on a download control the hero replaced (Pause becomes Resume in place,
/// `preserveActionFocus`): `Some(None)` keeps it, `Some(key)` moves it, never to Cancel, and
/// `None` leaves it to the page.
pub(super) fn replacement(app: &App, game: &Game, focused: &str) -> Option<Option<String>> {
    let j = listed(app, game)?;
    let prefix = format!("job:{}:", j.key());
    focused.strip_prefix(&prefix)?;
    let keys: Vec<String> = heroes(app, game, variants(app, &game.key()).len())
        .iter()
        .filter(|h| matches!(h, Hero::Job { .. } | Hero::JobCancel(_)))
        .map(Hero::key)
        .collect();
    if keys.iter().any(|k| k == focused) {
        return Some(None);
    }
    let toggle = keys.into_iter().find(|key| !key.ends_with(":cancel"));
    toggle.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_names_the_reason_size_speed_and_time_left_while_it_runs() {
        let job = |over: Value| {
            let mut raw = json!({"id": "d", "kind": "download", "phase": {"state": "running"},
                "progress": {"done": 1073741824u64, "total": 4294967296u64,
                    "bytes_per_second": 10485760, "eta_seconds": 300}});
            for (k, v) in over.as_object().cloned().unwrap_or_default() {
                raw[k] = v;
            }
            Job::from_value(&raw).unwrap()
        };
        let running = detail(&job(json!({})));
        assert_eq!(running.matches(" · ").count(), 2, "{running}");
        let paused = detail(&job(json!({"phase": {"state": "paused_by_user"}})));
        assert!(!paused.contains(" · "), "{paused}");
        let failed = detail(&job(
            json!({"phase": {"state": "failed"}, "status": "Disk full"}),
        ));
        assert!(failed.starts_with("Disk full · "), "{failed}");
        let taken = detail(&job(
            json!({"phase": {"state": "failed"}, "status": "raw", "last_error_code": "folder-taken"}),
        ));
        assert!(taken.starts_with("The game's folder has files"), "{taken}");
    }
}
