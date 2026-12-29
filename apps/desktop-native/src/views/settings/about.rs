//! About and the bundled licence notices.
pub(crate) mod credits;
mod shadow;
use crate::app::{App, Message};
use crate::focus::Rect;
use crate::state::{dialogs::Dialog, titles};
use crate::tokens::{self as t, Palette};
use crate::ui::motion::baseline;
use crate::views::app_update;
use crate::{i18n, ui};
pub use credits::layout;
use iced::widget::{column, container, row, scrollable, svg, text};
use iced::{Alignment::Center, Element, Length, Task};

pub use credits::CREDITS;
pub const OWN_LICENSE: usize = CREDITS.len() - 1;

pub fn license_key() -> String {
    format!("{PREFIX}{OWN_LICENSE}")
}

const POINTS: [(&str, &str); 4] = [
    ("library", "library"),
    ("tv", "anywhere"),
    ("zap", "hassle"),
    ("settings", "settings"),
];
pub const PREFIX: &str = "settings:about:";
/// The row that opens the first open once more.
pub const SET_UP: &str = "settings:about:set-up";
const WIDTH: f32 = 760.;
const STORY: f32 = 620.;
const LOGO: f32 = 96.;
/// The box and the name beside it, as wide as the drawing.
const LOGO_ASPECT: f32 = 690. / 256.;
/// How far the update's button is under the top of the page, and the row Set up MyGS under it.
const HERO: f32 = 232.1;
const UNDER: f32 = t::BUTTON_HEIGHT + t::SPACE_2 + t::FIELD_LINE + t::SPACE_4;

fn build_line(version: &str, commit: &str, date: &str) -> String {
    [version, commit, date]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn scrolling() -> scrollable::Direction {
    scrollable::Direction::Vertical(scrollable::Scrollbar::hidden())
}

fn paragraphs(body: &str) -> Vec<String> {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let mut result = Vec::new();
    let mut words = Vec::new();
    for line in normalized.lines().map(str::trim).chain([""]) {
        if line.is_empty() {
            if !words.is_empty() {
                result.push(words.join(" "));
                words.clear();
            }
        } else {
            words.push(line);
        }
    }
    result
}

pub(super) fn sync_focus(app: &mut App) {
    if !super::on_page(app) || app.settings_page.category != Some("About") {
        app.settings_page.about_focus_visible = false;
    } else if app.route.modal.is_empty() && app.input.mode.shows_focus() {
        app.settings_page.about_focus_visible = app
            .focus
            .focused
            .as_deref()
            .is_some_and(|key| key.starts_with(PREFIX));
    }
}

fn lit(app: &App, key: &str) -> bool {
    app.focus.focused.as_deref() == Some(key)
        && (app.input.mode.shows_focus() || app.settings_page.about_focus_visible)
}

/// The update's button under the version, where the view draws it.
pub fn update_items(app: &App, x: f32, top: f32, room: f32) -> Vec<(String, Rect, &'static str)> {
    let buttons = app_update::buttons(app, true);
    // Only the line stands there while there is nothing to press.
    let none = if buttons.is_empty() {
        t::BUTTON_HEIGHT + t::SPACE_2
    } else {
        0.
    };
    let gaps = buttons.len().saturating_sub(1) as f32 * t::SPACE_2;
    let wide = buttons.iter().map(|b| b.2).sum::<f32>() + gaps;
    let left = x;
    let mut x = x + (room - wide) / 2.;
    let mut items = Vec::new();
    for (key, _, width) in buttons {
        let rect = Rect::new(x, top + HERO, width, t::BUTTON_HEIGHT);
        items.push((format!("{PREFIX}{key}"), rect, "about-update"));
        x += width + t::SPACE_2;
    }
    let wide = room.min(t::SETUP_WIDTH);
    let rect = Rect::new(
        left + (room - wide) / 2.,
        top + HERO + UNDER - none,
        wide,
        t::ROW_HEIGHT,
    );
    items.push((SET_UP.to_owned(), rect, "about-set-up"));
    items
}

/// Whether it stands at the top; the licences are at the end.
pub fn is_top(key: &str) -> bool {
    key == SET_UP || is_update(key)
}

fn is_update(key: &str) -> bool {
    let key = key.strip_prefix(PREFIX);
    key.is_some_and(|key| [app_update::MAIN, app_update::PAGE].contains(&key))
}

pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if is_update(key) {
        return app_update::confirm(app, key.strip_prefix(PREFIX)?);
    }
    if key == SET_UP {
        return Some(crate::views::onboarding::open(app));
    }
    let index = key.strip_prefix(PREFIX)?.parse::<usize>().ok()?;
    let name = CREDITS.get(index)?.0;
    let title = i18n::t_with(app.language, "about.creditLicense", &[("name", name)]);
    crate::views::dialogs::app::open(
        app,
        Dialog::License {
            index,
            loaded: false,
            title,
            close: i18n::t(app.language, "common.close"),
        },
    );
    Some(Task::done(Message::Dialogs(
        crate::views::dialogs::app::Msg::LicenseRead(index),
    )))
}

// Settings.svelte puts the field padding inside the scrolling box. In particular,
// the last 20 px of the viewport remain available for partially visible rows.
fn insets() -> iced::Padding {
    iced::Padding::new(t::SPACE_3 / 2.)
        .top(t::SPACE_1)
        .bottom(t::SPACE_5)
}

fn set_up(app: &App, p: Palette) -> Element<'_, Message> {
    let mut row = ui::row::Row::new(
        i18n::tr("Set up MyGS"),
        ui::row::End::opens(""),
        lit(app, SET_UP),
    );
    row.lead = Some((ui::icon("rotate-ccw", t::ICON, p.muted).into(), 0.));
    super::hot(row.view(p, Some(super::press(SET_UP))), SET_UP)
}

/// A single line is centred by what holds it: iced draws a centred Arabic one outside its box
/// (`ui::start`).
pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let widths = credits::widths();
    let word = |key: &str| i18n::t(app.language, key);
    let label = |key: &str| {
        text(word(key).to_uppercase())
            .size(t::TYPE_12)
            .font(credits::LABEL)
            .line_height(iced::Pixels(t::TYPE_16))
            .shaping(text::Shaping::Advanced)
            .color(p.muted)
    };
    let build = build_line(
        env!("CARGO_PKG_VERSION"),
        env!("MYGS_BUILD_COMMIT"),
        env!("MYGS_BUILD_DATE"),
    );
    let pill = |bg| {
        move |_: &iced::Theme| container::Style {
            background: Some(iced::Background::Color(bg)),
            border: iced::Border {
                radius: t::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    };
    let hero = column![
        container(crate::accessibility::mark(
            iced::widget::stack![
                Element::new(shadow::Shadow),
                svg(crate::icons::box_logo())
                    .width(LOGO * LOGO_ASPECT)
                    .height(LOGO)
            ]
            .into(),
            || crate::accessibility::Spec::new(accesskit::Role::Image, "MyGS")
        ))
        .padding(iced::Padding::ZERO.bottom(t::SPACE_3)),
        text(word("about.tagline"))
            .size(t::TYPE_20)
            .line_height(text::LineHeight::Relative(1.65))
            .font(t::FONT_SEMIBOLD),
        container(
            row![
                container(
                    text(word("about.version"))
                        .shaping(text::Shaping::Advanced)
                        .line_height(text::LineHeight::Relative(1.65))
                        .size(t::TYPE_12)
                        .font(t::FONT_BOLD)
                )
                .padding([t::LINE, t::SPACE_2])
                .style(pill(p.raised)),
                text(build)
                    .shaping(text::Shaping::Advanced)
                    .line_height(text::LineHeight::Relative(1.65))
                    .size(t::TYPE_14)
                    .color(p.muted)
            ]
            .align_y(Center)
            .spacing(t::SPACE_2)
        )
        .padding(iced::Padding::ZERO.top(t::SPACE_2)),
        container(app_update::about_view(
            app,
            PREFIX,
            |key| lit(app, key),
            super::press,
            p
        ))
        .padding(iced::Padding::ZERO.top(t::SPACE_2)),
        container(set_up(app, p))
            .max_width(t::SETUP_WIDTH)
            .padding(iced::Padding::ZERO.top(t::SPACE_2))
    ]
    .spacing(t::SPACE_2)
    .align_x(Center);
    let story = column(["about.story1", "about.story2"].map(|k| {
        baseline(
            text(word(k))
                .shaping(text::Shaping::Advanced)
                .center()
                .width(Length::Fill)
                .size(t::TYPE_16)
                .line_height(text::LineHeight::Relative(1.6))
                .color(p.muted),
            -t::LINE,
        )
    }))
    .spacing(t::SPACE_3)
    .max_width(STORY);
    let mut points = column![].spacing(t::SPACE_6);
    for chunk in POINTS.chunks(if app.window_size.width <= 900. { 2 } else { 4 }) {
        points = points.push(
            row(chunk.iter().map(|(icon, id)| {
                column![
                    container(ui::icon(icon, t::KEY_SIZE, p.accent))
                        .center(t::BUTTON_HEIGHT)
                        .style(pill(p.accent_soft)),
                    container(baseline(
                        text(word(&format!("about.{id}.title")))
                            .shaping(text::Shaping::Advanced)
                            .line_height(text::LineHeight::Relative(1.45))
                            .size(t::TYPE_16)
                            .font(t::FONT_BOLD),
                        -t::LINE
                    ))
                    .center_x(Length::Fill)
                    .padding(iced::Padding::ZERO.top(t::SPACE_2)),
                    text(word(&format!("about.{id}.text")))
                        .width(Length::Fill)
                        .shaping(text::Shaping::Advanced)
                        .size(t::TYPE_14)
                        .line_height(text::LineHeight::Relative(1.45))
                        .color(p.muted)
                        .center()
                ]
                .align_x(Center)
                .spacing(t::SPACE_1)
                .width(Length::Fill)
                .into()
            }))
            .spacing(t::SPACE_6),
        );
    }
    // CSS paints a one-pixel divider on a device pixel even when a preceding
    // paragraph has a fractional line height. Preserve the layout coordinates.
    let border = || {
        ui::motion::layer(
            container(iced::widget::Space::new())
                .height(t::LINE)
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(p.line.into()),
                    ..Default::default()
                }),
            ui::motion::Effect::SnapIcon,
        )
    };
    let mut body = column![
        hero,
        story,
        column![border(), points.padding([t::SPACE_6, 0.]), border()]
    ]
    .width(Length::Fill)
    .max_width(WIDTH)
    .spacing(t::SPACE_8)
    .align_x(Center);
    let pad = insets();
    let (inset, rail, gap, _) = super::workspace::geometry(app.window_size.width);
    let available = app.window_size.width - t::GRID_SCROLLBAR - 2. * inset - rail - gap - pad.x();
    let mut sources = Vec::new();
    for g in &app.library.games {
        let name = g.source_name();
        if !sources.contains(&name) {
            sources.push(name);
        }
        if sources.len() == 8 {
            break;
        }
    }
    if !sources.is_empty() {
        let sizes: Vec<_> = sources
            .iter()
            .map(|name| {
                t::KEY_SIZE + t::SPACE_2 + credits::measure(name, t::FONT_SEMIBOLD, t::TYPE_14)
            })
            .collect();
        let heading = credits::measure(
            &word("about.sources").to_uppercase(),
            credits::LABEL,
            t::TYPE_12,
        );
        let width = (heading + sizes.iter().sum::<f32>() + sizes.len() as f32 * t::SPACE_6)
            .min(available)
            .min(WIDTH);
        let mut group = column![container(label("about.sources")).center_x(Length::Fill)]
            .width(width)
            .spacing(t::SPACE_3)
            .align_x(Center);
        for range in credits::wrap(&sizes, width, t::SPACE_6) {
            let line = row(range.map(|i| {
                let name = sources[i];
                row![
                    ui::motion::layer(
                        ui::cover::source_mark(titles::source_icon(name), t::KEY_SIZE),
                        ui::motion::Effect::SnapIcon
                    ),
                    baseline(
                        text(name)
                            .size(t::TYPE_14)
                            .line_height(iced::Pixels(t::FIELD_LINE))
                            .shaping(text::Shaping::Advanced)
                            .font(t::FONT_SEMIBOLD),
                        t::LINE / 2.
                    )
                ]
                .align_y(Center)
                .spacing(t::SPACE_2)
                .into()
            }))
            .spacing(t::SPACE_6);
            group = group.push(line);
        }
        body = body.push(group);
    }
    let credit = |i: usize| {
        let (name, license, _) = CREDITS[i];
        let key = format!("{PREFIX}{i}");
        let line = row![
            text(name)
                .size(t::TYPE_14)
                .font(credits::CREDIT)
                .shaping(text::Shaping::Advanced)
                .line_height(iced::Pixels(t::FIELD_LINE)),
            container(
                text(license)
                    .shaping(text::Shaping::Advanced)
                    .line_height(iced::Pixels(t::TYPE_16))
                    .size(t::TYPE_12)
                    .font(t::FONT_SEMIBOLD)
                    .color(p.muted)
            )
            .padding(iced::Padding::ZERO.top(t::LINE * 2.))
        ]
        .spacing(t::SPACE_2);
        let control = crate::accessibility::button(
            container(line)
                .height(t::SPACE_10)
                .padding(iced::Padding::ZERO.top(t::SPACE_2)),
        )
        .padding([0., t::SPACE_3])
        .width(widths[i])
        .on_press(super::press(&key))
        .style(move |_, _| iced::widget::button::Style {
            text_color: p.fg,
            ..Default::default()
        });
        super::hot(
            ui::motion::animate(
                control,
                ui::motion::Effect::Control,
                lit(app, &key),
                true,
                iced::Color::TRANSPARENT,
            ),
            &key,
        )
    };
    let credits = column(
        credits::lines(available.min(WIDTH))
            .into_iter()
            .map(|line| row(line.map(credit)).spacing(t::SPACE_1).into()),
    )
    .spacing(t::SPACE_1)
    .align_x(Center);
    let key = license_key();
    let license = super::hot(
        ui::button::action(
            word("about.license"),
            None,
            ui::button::Look::Secondary,
            lit(app, &key),
            p,
            Some(super::press(&key)),
        ),
        &key,
    );
    body = body
        .push(
            column![label("about.builtWith"), credits]
                .spacing(t::SPACE_2)
                .align_x(Center),
        )
        .push(
            column![
                license,
                baseline(
                    text(i18n::t_with(
                        app.language,
                        "about.openSource",
                        &[("license", "MIT")]
                    ))
                    .size(t::TYPE_12)
                    .line_height(text::LineHeight::Relative(1.65))
                    .color(p.muted),
                    -t::LINE
                )
            ]
            .align_x(Center)
            .spacing(t::SPACE_3),
        );
    scrollable(
        container(
            container(body)
                .center_x(Length::Fill)
                .padding(iced::Padding::ZERO.top(t::SPACE_6).bottom(t::SPACE_8)),
        )
        .padding(pad)
        .width(Length::Fill),
    )
    .direction(scrolling())
    .id(super::PANE_ID)
    .height(Length::Fill)
    .width(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moving_the_mouse_keeps_the_keyboard_credit_lit_but_clicking_switches_modality() {
        use crate::input::InputMode;
        let mut app = App::default();
        app.go(crate::app::Section::Settings);
        app.settings_page.category = Some("About");
        let key = "settings:about:0";
        app.focus.focus(key);
        app.input.mode = InputMode::Keyboard;
        sync_focus(&mut app);
        app.input.mode = InputMode::Mouse;
        sync_focus(&mut app);
        assert!(lit(&app, key));
        let _ = super::super::update(&mut app, super::super::Msg::Press(key.into()));
        assert!(!app.settings_page.about_focus_visible);
    }

    #[test]
    fn license_paragraphs_join_hard_wraps() {
        assert_eq!(
            paragraphs(
                "MIT License\r\n\r\nPermission is hereby granted,\n  free of charge.\n \nEnd\n"
            ),
            [
                "MIT License",
                "Permission is hereby granted, free of charge.",
                "End"
            ]
        );
        assert!(paragraphs("").is_empty());
        assert!(CREDITS.iter().all(|c| !paragraphs(c.2).is_empty()));
        assert!(
            CREDITS[OWN_LICENSE]
                .2
                .contains("Copyright (c) 2026 MyGS contributors")
        );
    }
    #[test]
    fn build_includes_only_known_parts() {
        assert_eq!(
            build_line("1.2.3", "development", ""),
            "1.2.3 · development"
        );
        assert_eq!(
            build_line("1.2.3", "abc1234", "Nov 16, 2026"),
            "1.2.3 · abc1234 · Nov 16, 2026"
        );
    }
    #[test]
    fn only_the_credits_and_own_licence_are_focus_stops() {
        let stops = layout(0., 716., WIDTH + t::SPACE_4, i18n::Language::En);
        assert_eq!(stops.len(), CREDITS.len());
        assert_eq!(stops.last().unwrap().0, license_key());
        assert!(confirm(&mut App::default(), &format!("{PREFIX}{}", CREDITS.len())).is_none());
    }
}
