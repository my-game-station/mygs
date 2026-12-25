//! Keep the owner's place when a job's actions or section change.
use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::settings_pages::runtime::IN_USE;
use crate::state::settings_pages::{Kind as LineKind, Line};
pub(super) fn removal(app: &App, k: &str) -> Option<Line> {
    let id = k.strip_prefix(pages::PAGE)?;
    if !id.starts_with("tool:rm:") && !id.starts_with("component:rm:") {
        return None;
    }
    app.settings_page
        .pages
        .find("Compatibility", id)
        .filter(|row| row.kind == LineKind::Action && row.enabled)
}
/// The titles of the games pinned to the version a `tool:rm:<id>` line removes.
pub(super) fn pinned<'a>(app: &'a App, key: &str) -> Vec<&'a str> {
    let Some(id) = key.strip_prefix("tool:rm:") else {
        return vec![];
    };
    let jobs = &app.settings_page.pages.compat.jobs;
    jobs["protonUse"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tool| tool["id"] == id)
        .flat_map(|tool| tool["pinnedIds"].as_array().into_iter().flatten())
        .filter_map(|game| {
            let game = app.library.games.iter().find(|g| g.id == *game)?;
            Some(game.title.as_str())
        })
        .collect()
}
pub(super) fn step(app: &mut App, d: Direction) -> Option<Task<Message>> {
    let k = app.focus.focused.as_deref()?.strip_prefix(pages::PAGE)?;
    if app.settings_page.category != Some("Compatibility")
        || app.settings_page.pages.versions.is_none()
    {
        return None;
    }
    let list = app
        .settings_page
        .pages
        .blocks("Compatibility")
        .into_iter()
        .flat_map(|b| b.lines)
        .collect::<Vec<_>>();
    let i = list.iter().position(|l| l.key == k)?;
    let cancel = k.starts_with("cancel:");
    let job = k.starts_with("pause:") || k.starts_with("resume:");
    let next = match d {
        Direction::Right if job => i + 1,
        Direction::Left if cancel => i.checked_sub(1)?,
        Direction::Down if job => i + 2,
        Direction::Up if cancel => i.checked_sub(2)?,
        _ => return None,
    };
    if let Some(l) = list.get(next) {
        app.focus.focus(pages::key(&l.key));
    }
    Some(focus_moved(app))
}
pub(super) fn job_focus(app: &App) -> Option<String> {
    if !app.route.modal.is_empty() || app.settings_page.category != Some("Compatibility") {
        return None;
    }
    let key = app.focus.focused.as_deref()?.strip_prefix(pages::PAGE)?;
    let pages = &app.settings_page.pages;
    if key.starts_with("install:") {
        return pages.find("Compatibility", key).map(|l| l.label);
    }
    pages.runtime_version(key)
}
pub(super) fn restore(app: &mut App, version: Option<String>) {
    if let Some(version) = version
        && let Some(target) = app.settings_page.pages.runtime_target(&version)
    {
        app.focus.focus(pages::key(&target));
    } else if app.route.modal.is_empty()
        && app.settings_page.category == Some("Compatibility")
        && app.settings_page.pages.versions.is_some()
        && let Some(key) = app
            .focus
            .focused
            .as_deref()
            .and_then(|k| k.strip_prefix(pages::PAGE))
        && key.starts_with("tool:")
        && app
            .settings_page
            .pages
            .find("Compatibility", key)
            .is_some_and(|r| r.kind == LineKind::Info)
        && let Some(row) = app.settings_page.pages.find("Compatibility", "install:0")
    {
        // A read-only tool description cannot take initial focus. The first
        // download becomes available when the release list arrives.
        app.focus.focus(pages::key(&row.key));
    }
}
pub(super) fn help(app: &App, k: &str) -> Option<String> {
    let key = k.strip_prefix(pages::PAGE)?;
    let l = app.settings_page.pages.find("Compatibility", key)?;
    if l.help == IN_USE {
        return Some(i18n::t(app.language, IN_USE));
    }
    let jobs = &app.settings_page.pages.compat.jobs;
    for group in ["protonUse", "olderTools"] {
        for tool in jobs[group].as_array().into_iter().flatten() {
            if tool["id"]
                .as_str()
                .is_some_and(|id| key.ends_with(&format!(":{id}")))
            {
                let names = tool["gameIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| {
                        app.library
                            .games
                            .iter()
                            .find(|g| g.id == *id)
                            .map(|g| g.title.as_str())
                    })
                    .collect::<Vec<_>>();
                if !names.is_empty() {
                    return Some(tr_with("Used by {names}", &[("names", &names.join(", "))]));
                }
            }
        }
    }
    (!l.help.is_empty()).then_some(l.help)
}
pub(super) fn job<'a>(app: &App, l: &Line, p: Palette) -> Option<Element<'a, Message>> {
    let job = l
        .key
        .strip_prefix("pause:")
        .or_else(|| l.key.strip_prefix("resume:"))?;
    let action = |key: &str, label: &str| {
        let focus = pages::key(key);
        hot(
            ui::button::plain(
                label.to_owned(),
                None,
                false,
                lit(app, &focus),
                p,
                press(&focus),
            ),
            &focus,
        )
    };
    let words = iced::widget::column![
        text(l.label.clone())
            .font(tokens::face(650))
            .size(tokens::TYPE_14),
        text(l.help.clone()).size(tokens::TYPE_12).color(p.muted)
    ]
    .spacing(tokens::SPACE_1);
    let row = row![
        words,
        Space::new().width(Length::Fill),
        action(&l.key, &l.value),
        action(&format!("cancel:{job}"), tr("Cancel"))
    ]
    .align_y(iced::Alignment::Center)
    .spacing(tokens::SPACE_2);
    Some(
        container(row)
            .padding([0., tokens::SPACE_3])
            .center_y(if versions(&app.settings_page) {
                tokens::VERSION_PROGRESS
            } else {
                tokens::ROW_HEIGHT
            })
            .style(move |_| ui::row::plain(ui::row::Ground::Rest, p))
            .into(),
    )
}

pub(super) fn versions(page: &settings::SettingsPage) -> bool {
    page.category == Some("Compatibility")
        && page
            .pages
            .versions
            .as_deref()
            .is_some_and(|v| !matches!(v, "advanced" | "older"))
}

pub(super) fn height(key: &str) -> Option<f32> {
    match key.split(':').next()? {
        "used" => Some(tokens::VERSION_READ_ONLY),
        "tool" | "install" => Some(tokens::VERSION_ACTION),
        "pause" | "resume" | "cancel" => Some(tokens::VERSION_PROGRESS),
        _ => None,
    }
}

pub(super) fn version_row<'a>(app: &App, line: &Line, p: Palette) -> Option<Element<'a, Message>> {
    if !versions(&app.settings_page)
        || !line.key.starts_with("used:")
            && !line.key.starts_with("tool:rm:")
            && !line.key.starts_with("install:")
    {
        return None;
    }
    let key = pages::key(&line.key);
    let focused = lit(app, &key);
    let mut title = row![
        text(line.label.clone())
            .font(tokens::face(650))
            .size(tokens::TYPE_14)
            .line_height(iced::Pixels(tokens::FIELD_LINE))
            .shaping(text::Shaping::Advanced)
    ]
    .spacing(tokens::SPACE_2)
    .align_y(iced::Alignment::Center);
    let mut caption = i18n::t(app.language, &line.help);
    if let Some(id) = line.key.strip_prefix("used:")
        && let Some(tool) = app.settings_page.pages.compat.jobs["protonUse"]
            .as_array()
            .and_then(|rows| rows.iter().find(|v| v["id"] == id))
        && tool["games"].as_u64().is_some()
        && line.help == IN_USE
    {
        title = title.push(ui::badge::pill(&caption, ui::badge::Pill::Tag, p.info, p));
        let count = tool["games"].as_u64().unwrap_or_default();
        let size =
            crate::state::downloads::format_bytes(tool["bytes"].as_f64().unwrap_or_default());
        let used = crate::i18n::count(count as usize, "Used by 1 game", "Used by {n} games");
        caption = format!("{size} · {used}");
    }
    let content = iced::widget::column![
        title,
        text(caption)
            .size(tokens::TYPE_12)
            .color(p.muted)
            .line_height(iced::Pixels(tokens::SPACE_4))
            .shaping(text::Shaping::Advanced)
    ]
    .spacing(tokens::SPACE_1);
    let mut body = row![content.width(Length::Fill)].align_y(iced::Alignment::Center);
    if !line.value.is_empty() {
        let icon = if line.key.starts_with("install:") {
            "download"
        } else {
            "trash-2"
        };
        body = body.push(ui::button::action(
            line.value.clone(),
            Some(icon),
            ui::button::Look::Secondary,
            focused,
            p,
            line.enabled.then(|| press(&key)),
        ));
    }
    let row = container(body)
        .padding(
            iced::Padding::ZERO
                .left(tokens::SPACE_5 + tokens::LINE)
                .right(tokens::FIELD_PAD),
        )
        .center_y(height(&line.key)?)
        .style(move |_| ui::row::plain(ui::row::Ground::focus(focused), p));
    Some(hot(row.into(), &key))
}
