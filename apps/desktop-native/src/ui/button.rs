//! Buttons: `ui/BackButton.svelte`, and the plain `ui/Button.svelte` and `ui/IconButton.svelte`
//! shapes the Library needs (their other variants come with the dialogs).
use crate::accessibility::{self as a11y, Spec};
use crate::focus::{Item, Rect};
use crate::i18n::tr;
use crate::tokens::{self, Palette};
use iced::widget::{button, row, text};
use iced::{Border, Element};

/// The pointer's way back at the top of a page. The controller uses B, so its focus item is
/// skipped by directional movement (`data-focus-skip`).
pub fn back<'a, M: Clone + 'static>(
    label: String,
    palette: Palette,
    on_press: M,
) -> Element<'a, M> {
    back_style(label, palette, on_press, false)
}

pub fn text_back<'a, M: Clone + 'static>(
    label: String,
    palette: Palette,
    on_press: M,
) -> Element<'a, M> {
    back_style(label, palette, on_press, true)
}

fn back_style<'a, M: Clone + 'static>(
    label: String,
    palette: Palette,
    on_press: M,
    compact: bool,
) -> Element<'a, M> {
    let (icon, size, gap, height) = if compact {
        (
            tokens::BUTTON_ICON,
            tokens::TYPE_14,
            tokens::SPACE_2,
            tokens::TEXT_ACTION_HEIGHT,
        )
    } else {
        (
            tokens::TYPE_16,
            tokens::TYPE_16,
            tokens::BUTTON_GAP,
            tokens::BUTTON_PLAIN_HEIGHT,
        )
    };
    let ink = palette.back;
    let press = Some(on_press);
    let semantic = a11y::press(|| Spec::button(&label, true), &press);
    let button = button(
        iced::widget::container(
            row![
                super::motion::layer(
                    super::icon("arrow-left", icon, ink),
                    super::motion::Effect::SnapIcon
                ),
                text(label)
                    .size(size)
                    .font(tokens::FONT_BOLD)
                    .shaping(text::Shaping::Advanced)
                    .color(ink),
            ]
            .spacing(gap)
            .align_y(iced::Alignment::Center),
        )
        .center_y(height),
    )
    .padding(0)
    .on_press_maybe(press)
    .style(|_, _| button::Style::default());
    a11y::control(button.into(), semantic)
}

/// A button's look (`Button`'s variants).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Primary,
    Secondary,
    Danger,
    Text,
    Plain,
    Subtle,
    Solid,
}

/// `Button`: primary (accent ground) or secondary, with an optional leading icon. Focus is
/// grow, glow and tint.
pub fn plain<'a, M: Clone + 'static>(
    label: String,
    icon: Option<&str>,
    primary: bool,
    lit: bool,
    palette: Palette,
    on_press: M,
) -> Element<'a, M> {
    let look = if primary {
        Look::Primary
    } else {
        Look::Secondary
    };
    action(label, icon, look, lit, palette, Some(on_press))
}

/// `Button` in any look; without a message it is disabled (dimmed, takes no clicks).
pub fn action<'a, M: Clone + 'static>(
    label: String,
    icon: Option<&str>,
    look: Look,
    lit: bool,
    palette: Palette,
    on_press: Option<M>,
) -> Element<'a, M> {
    sized(label, icon, look, lit, palette, on_press, None)
}

/// How wide `action` draws a button with this label, with an icon before it or without.
pub fn width(label: &str, icon: bool, look: Look) -> f32 {
    let line = tokens::TITLE_HEIGHT;
    let (font, size) = (tokens::FONT_BOLD, tokens::TYPE_14);
    let words = super::measure(label, font, size, line, f32::INFINITY);
    let icon = if icon {
        tokens::BUTTON_ICON + tokens::BUTTON_GAP
    } else {
        0.
    };
    // Only these two have an edge.
    let edge = matches!(look, Look::Secondary | Look::Danger);
    let edge = if edge { tokens::LINE } else { 0. };
    words.width + icon + 2. * (tokens::BUTTON_PAD + edge)
}

/// Whether buttons with these bold labels fit side by side in `room`.
pub fn side_by_side(labels: &[String], size: f32, pad: f32, gap: f32, room: f32) -> bool {
    let width = |label: &String| {
        let line = tokens::TITLE_HEIGHT;
        let words = super::measure(label, tokens::FONT_BOLD, size, line, f32::INFINITY);
        words.width.ceil() + 2. * pad
    };
    labels.iter().map(width).sum::<f32>() + gap * labels.len().saturating_sub(1) as f32 <= room
}

/// `action` at a fixed width, its content centred (a column of buttons that lines up). An
/// empty label draws the icon alone.
pub fn sized<'a, M: Clone + 'static>(
    label: String,
    icon: Option<&str>,
    look: Look,
    lit: bool,
    palette: Palette,
    on_press: Option<M>,
    width: Option<f32>,
) -> Element<'a, M> {
    Action {
        look,
        width,
        large: false,
    }
    .view(label, icon, lit, palette, on_press)
}

/// Subtle and solid have no shared CSS declarations beyond the base
/// button. Their callers supply the particular surface.
pub struct Action {
    pub look: Look,
    pub width: Option<f32>,
    pub large: bool,
}
impl Action {
    pub fn view<'a, M: Clone + 'static>(
        self,
        label: String,
        icon: Option<&str>,
        lit: bool,
        p: Palette,
        press: Option<M>,
    ) -> Element<'a, M> {
        self.draw(label, icon, lit, p, press, None)
    }

    /// `row` makes it a menu's row, with an arrow or without.
    fn draw<'a, M: Clone + 'static>(
        self,
        label: String,
        icon: Option<&str>,
        lit: bool,
        p: Palette,
        press: Option<M>,
        row: Option<bool>,
    ) -> Element<'a, M> {
        use Look::*;
        let Self { look, width, large } = self;
        let enabled = press.is_some();
        let semantic = a11y::press(
            || {
                let name = if label.is_empty() {
                    icon.map_or(tr("Action"), icon_label)
                } else {
                    &label
                };
                let mut spec = Spec::button(name, enabled);
                if row.is_some() {
                    spec.role = accesskit::Role::MenuItem;
                }
                spec
            },
            &press,
        );
        let opacity = if enabled { 1. } else { tokens::DISABLED };
        let [danger, danger_hover, danger_ink, danger_edge] = p.danger_button;
        let base = matches!(look, Subtle | Solid | Plain);
        let (height, pad) = if large {
            (tokens::BUTTON_LARGE_HEIGHT, tokens::BUTTON_LARGE_PAD)
        } else if base {
            (tokens::BUTTON_PLAIN_HEIGHT, tokens::BUTTON_PLAIN_PAD)
        } else if look == Text {
            (tokens::TEXT_ACTION_HEIGHT, 0.)
        } else {
            (tokens::BUTTON_HEIGHT, tokens::BUTTON_PAD)
        };
        let ink = match look {
            Primary => p.on_accent,
            Danger => danger_ink,
            Text => tokens::TEXT_ACTION,
            _ => p.fg,
        };
        let edge = match look {
            Secondary => tokens::SECONDARY_BORDER,
            Danger => danger_edge,
            _ => iced::Color::TRANSPARENT,
        };
        let rest = f32::from(look == Primary && row.is_none() && super::motion::is_pointing());
        // The icon's colour, which in a window goes with the fill.
        let shown = std::rc::Rc::new(std::cell::Cell::new(ink));
        // `.icon-only { padding-inline: 0 }`: a fixed-width icon button centres its icon.
        let pad = if label.is_empty() && width.is_some() {
            0.
        } else {
            pad + if edge.a > 0. { tokens::LINE } else { 0. }
        };
        let mut line = row![]
            .spacing(if look == Text {
                tokens::SPACE_2
            } else {
                tokens::BUTTON_GAP
            })
            .align_y(iced::Alignment::Center);
        if let Some(icon) = icon {
            let size = if large {
                tokens::NAV_ICON
            } else {
                tokens::BUTTON_ICON
            };
            let glyph = if large && look == Primary && icon == "play" {
                super::glyph(crate::icons::styled(icon, "2", true), size, ink)
            } else {
                let shown = shown.clone();
                super::icon(icon, size, ink).style(move |_, _| iced::widget::svg::Style {
                    color: Some(shown.get()),
                })
            };
            line = line.push(if icon == "loader-circle" && !large {
                super::loading::spinner(size, ink.scale_alpha(opacity), 0.)
            } else {
                super::motion::layer(
                    glyph.opacity(opacity),
                    if large && look == Primary && icon == "loader-circle" {
                        super::motion::Effect::LaunchIcon(ink.scale_alpha(opacity))
                    } else {
                        super::motion::Effect::SnapIcon
                    },
                )
            })
        }
        if !label.is_empty() {
            line = line.push(
                text(super::words(label))
                    .font(tokens::FONT_BOLD)
                    .shaping(iced::widget::text::Shaping::Advanced)
                    .size(if base {
                        tokens::TYPE_16
                    } else {
                        tokens::TYPE_14
                    })
                    .line_height(iced::Pixels(if base {
                        tokens::SECTION_HEIGHT
                    } else {
                        tokens::FIELD_LINE
                    })),
            );
        }
        if let Some(arrow) = row {
            line = line.push(iced::widget::Space::new().width(iced::Length::Fill));
            if arrow {
                let arrow_ink = shown.clone();
                line = line.push(super::motion::layer(
                    super::icon("chevron-right", tokens::TYPE_16, ink)
                        .opacity(opacity)
                        .style(move |_, _| iced::widget::svg::Style {
                            color: Some(arrow_ink.get()),
                        }),
                    super::motion::Effect::SnapIcon,
                ));
            }
        }
        let width = if row.is_some() {
            iced::Length::Fill
        } else {
            width.map_or(iced::Length::Shrink, iced::Length::Fixed)
        };
        let content = iced::widget::container(line)
            .center_y(height)
            .center_x(match width {
                iced::Length::Fixed(_) => iced::Length::Fill,
                width => width,
            });
        let hover = std::rc::Rc::new(std::cell::Cell::new((0_f32, 0_f32)));
        let read = hover.clone();
        let button = button(content)
            .width(width)
            .padding([0., pad])
            .on_press_maybe(press)
            .style(move |_, _| {
                let window = super::motion::in_window();
                let (over, focus) = read.get();
                // What a window's button is filled. The mouse shows no focus, so that the answer
                // which focus would enter on is filled, and the pointer only lightens the others.
                let t = if window { focus.max(rest) } else { over };
                let filled = |fill| {
                    let still = tokens::mix(fill, p.raised, t);
                    let lighter = tokens::mix(fill, tokens::SECONDARY_HOVER, t);
                    Some(tokens::mix(lighter, still, over))
                };
                let bg = match look {
                    Primary | Secondary if window => filled(p.accent),
                    Danger if window => filled(p.danger_fill),
                    Primary => Some(tokens::mix(tokens::PRIMARY_HOVER, p.accent, t)),
                    Secondary => Some(tokens::mix(tokens::SECONDARY_HOVER, p.raised, t)),
                    Danger => Some(tokens::mix(danger_hover, danger, t)),
                    _ if window => Some(tokens::FOCUS_TINT.scale_alpha(focus.max(over))),
                    _ => None,
                };
                let ink = match look {
                    Primary | Secondary if window => tokens::mix(p.on_accent, p.fg, t),
                    Danger if window => tokens::mix(iced::Color::WHITE, p.danger, t),
                    Text => tokens::mix(tokens::TEXT_ACTION_HOVER, ink, over.max(focus)),
                    _ => ink,
                };
                shown.set(ink);
                button::Style {
                    background: bg.map(|c| c.scale_alpha(opacity).into()),
                    text_color: ink.scale_alpha(opacity),
                    border: Border {
                        radius: if bg.is_some() {
                            tokens::RADIUS_CONTROL
                        } else {
                            0.
                        }
                        .into(),
                        width: tokens::LINE,
                        color: if window {
                            iced::Color::TRANSPARENT
                        } else {
                            edge.scale_alpha(opacity)
                        },
                    },
                    snap: true,
                    ..Default::default()
                }
            });
        a11y::control(
            super::motion::control(button, look == Primary, lit, enabled, hover),
            semantic,
        )
    }
}

/// A row of a menu: its icon and words at the start and, when it goes on to a page, a window
/// or a question, an arrow at the end.
pub fn menu_row<'a, M: Clone + 'static>(
    item: &crate::state::menu::Item,
    lit: bool,
    palette: Palette,
    on_press: M,
) -> Element<'a, M> {
    let look = if item.danger {
        Look::Danger
    } else {
        Look::Secondary
    };
    let row = Action {
        look,
        width: None,
        large: false,
    };
    let (label, press) = (item.label.clone(), Some(on_press));
    row.draw(label, item.icon, lit, palette, press, Some(item.opens))
}

pub fn icon<'a, M: Clone + 'static>(
    name: &str,
    active: bool,
    lit: bool,
    palette: Palette,
    on_press: M,
) -> Element<'a, M> {
    icon_maybe(name, active, lit, palette, Some(on_press))
}

/// `icon`; without a message it is dimmed and takes no press.
pub fn icon_maybe<'a, M: Clone + 'static>(
    name: &str,
    active: bool,
    lit: bool,
    palette: Palette,
    press: Option<M>,
) -> Element<'a, M> {
    let ink = if active {
        palette.chosen
    } else {
        palette.muted
    };
    let enabled = press.is_some();
    let ink = ink.scale_alpha(if enabled { 1. } else { tokens::DISABLED });
    let semantic = a11y::press(
        || Spec {
            selected: Some(active),
            ..Spec::button(icon_label(name), enabled)
        },
        &press,
    );
    let control = crate::input::grow(
        button(
            iced::widget::container(super::icon(name, tokens::SWATCH, ink))
                .center(tokens::SPACE_10),
        )
        .padding(0)
        .on_press_maybe(press)
        .style(move |_, status| button::Style {
            background: if active {
                Some(palette.accent_soft.into())
            } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                Some(palette.raised.into())
            } else {
                None
            },
            text_color: ink,
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                ..Default::default()
            },
            ..Default::default()
        }),
        lit,
    );
    a11y::control(control, semantic)
}

/// A tool of a page's header that stays on until it is pressed again: its name, and whether
/// there is room to show it.
pub fn toggle<'a, M: Clone + 'static>(
    icon: &str,
    (name, named): (String, bool),
    on: bool,
    lit: bool,
    p: Palette,
    width: f32,
    press: M,
) -> Element<'a, M> {
    let press = Some(press);
    let semantic = a11y::press(
        || Spec {
            selected: Some(on),
            ..Spec::button(&name, true)
        },
        &press,
    );
    let ink = if on { p.chosen } else { p.muted };
    let mut content = iced::widget::row![super::icon(icon, tokens::BUTTON_ICON, ink)]
        .spacing(tokens::BUTTON_GAP)
        .align_y(iced::Alignment::Center);
    if named {
        content = content.push(
            iced::widget::text(name)
                .size(tokens::TYPE_14)
                .font(tokens::FONT_BOLD)
                .shaping(iced::widget::text::Shaping::Advanced)
                .wrapping(iced::widget::text::Wrapping::None)
                .color(if on { p.fg } else { p.muted }),
        );
    }
    let content = iced::widget::container(content)
        .center_x(width)
        .center_y(tokens::TOOL_SIZE);
    let control = crate::input::grow(
        button(content)
            .padding(0)
            .on_press_maybe(press)
            .style(move |_, status| button::Style {
                background: Some(
                    if on {
                        p.accent_soft
                    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                        p.raised
                    } else {
                        p.surface
                    }
                    .into(),
                ),
                border: Border {
                    radius: tokens::RADIUS_CONTROL.into(),
                    width: tokens::LINE,
                    color: if on { p.accent } else { p.line },
                },
                ..Default::default()
            }),
        lit,
    );
    a11y::control(control, semantic)
}

/// What an icon alone means, under it while the pointer is on it.
pub fn tip<'a, M: 'a>(content: Element<'a, M>, words: String, p: Palette) -> Element<'a, M> {
    use iced::widget::{container, text, tooltip};
    let words = text(words)
        .size(tokens::TYPE_12)
        .shaping(text::Shaping::Advanced)
        .color(p.fg);
    let words = container(words)
        .padding([tokens::SPACE_1, tokens::SPACE_2])
        .style(move |_| container::Style {
            background: Some(p.raised.into()),
            border: Border {
                radius: tokens::SPACE_2.into(),
                width: tokens::LINE,
                color: p.line,
            },
            ..Default::default()
        });
    tooltip(content, words, tooltip::Position::Bottom)
        .gap(tokens::SPACE_1)
        .into()
}

/// LibraryHeader's square IconButton variant.
pub fn tool<'a, M: Clone + 'static>(
    icon: &str,
    focused: bool,
    active: bool,
    p: Palette,
    press: M,
) -> Element<'a, M> {
    let press = Some(press);
    let semantic = a11y::press(|| Spec::button(icon_label(icon), true), &press);
    let control = crate::input::grow(
        button(
            iced::widget::container(super::motion::layer(
                super::icon(
                    icon,
                    tokens::BUTTON_ICON,
                    if active { p.info } else { p.muted },
                ),
                super::motion::Effect::SnapIcon,
            ))
            .center(tokens::TOOL_SIZE),
        )
        .padding(0)
        .on_press_maybe(press)
        .style(move |_, status| button::Style {
            background: Some(
                if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                    p.raised
                } else {
                    p.surface
                }
                .into(),
            ),
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                width: tokens::LINE,
                color: if active { p.accent } else { p.line },
            },
            ..Default::default()
        }),
        focused,
    );
    a11y::control(control, semantic)
}

/// The Back button's focus item: there for Tab and the pointer, never a directional target.
pub fn back_item(key: impl Into<String>, rect: Rect) -> Item {
    Item::new(key, rect).skipped()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus::{Direction, Focus};
    use std::collections::HashMap;

    #[test]
    fn large_actions_use_the_full_icon_slot() {
        for look in [Look::Primary, Look::Secondary] {
            let button = Action {
                look,
                width: None,
                large: true,
            }
            .view("Play".into(), Some("play"), true, tokens::DARK, Some(()));
            let boxes = crate::input::layout_boxes(button);
            assert_eq!(boxes[0].height, 49.);
            assert!(boxes.iter().any(|b| b.width == 19. && b.height == 19.));
        }
    }

    #[test]
    fn a_fixed_width_icon_button_keeps_the_full_icon() {
        let button = sized(
            String::new(),
            Some("trash-2"),
            Look::Secondary,
            false,
            tokens::DARK,
            Some(()),
            Some(tokens::JOB_ICON_BUTTON_WIDTH),
        );
        let boxes = crate::input::layout_boxes(button);
        assert_eq!(boxes[0].width, tokens::JOB_ICON_BUTTON_WIDTH);
        assert!(
            boxes
                .iter()
                .any(|b| b.width == tokens::BUTTON_ICON && b.height == tokens::BUTTON_ICON)
        );
    }

    #[test]
    fn directional_focus_never_lands_on_back() {
        let items = [
            back_item("back", Rect::new(0.0, 0.0, 1.0, 1.0)),
            Item::new("first", Rect::new(0.0, 2.0, 1.0, 1.0)),
        ];
        let mut focus = Focus::default();
        focus.focus("first");
        assert!(!focus.move_focus(&items, &HashMap::new(), Direction::Up));
        assert_eq!(focus.focused.as_deref(), Some("first"));
    }
}

#[test]
fn enabled_disabled_and_focused_buttons_have_identical_geometry() {
    for look in [Look::Primary, Look::Secondary, Look::Danger] {
        let bounds = |lit, press| {
            crate::input::layout_boxes(action(
                "Continue".into(),
                Some("check"),
                look,
                lit,
                tokens::DARK,
                press,
            ))[0]
        };
        let ordinary = bounds(false, Some(()));
        assert_eq!(ordinary.height, 44.);
        assert_eq!(ordinary, bounds(true, Some(())));
        assert_eq!(ordinary, bounds(false, None));
    }
}

/// The launcher's windows: at rest every answer has the same quiet ground.
#[test]
fn in_a_window_only_the_focused_answer_is_filled() {
    use crate::test_support::Stage;
    super::motion::reduced(false);
    let p = tokens::DARK;
    let ground = |look, lit, window| {
        let view = || {
            let button = sized(String::new(), None, look, lit, p, Some(()), Some(120.));
            let middle = iced::widget::container(button);
            if window {
                let middle = middle.center_x(iced::Length::Fill).into();
                super::dialog::card(middle, true, || ())
            } else {
                middle.center(iced::Length::Fill).into()
            }
        };
        let top = if window {
            tokens::WINDOW_CHROME_HEIGHT
        } else {
            0.
        };
        let size = iced::Size::new(800., 600.);
        let mut stage = Stage::new(size);
        stage.shot(view(), 0., None);
        let shot = stage.shot(view(), 1000., None).0;
        let [r, g, b, _] = shot.get_pixel(400, ((600. + top) / 2.) as u32).0;
        [r, g, b]
    };
    let bytes = |c: iced::Color| <[u8; 3]>::try_from(&c.into_rgba8()[..3]).unwrap();
    for (look, fill) in [
        (Look::Primary, p.accent),
        (Look::Secondary, p.accent),
        (Look::Danger, p.danger_fill),
    ] {
        assert_eq!(ground(look, false, true), bytes(p.raised), "{look:?}");
        assert_eq!(ground(look, true, true), bytes(fill), "{look:?}");
    }
    // The mouse shows no focus: the answer that focus would enter on is filled, and only that.
    super::motion::pointing(true);
    let still = [Look::Primary, Look::Secondary, Look::Danger].map(|l| ground(l, false, true));
    super::motion::pointing(false);
    assert_eq!(still, [p.accent, p.raised, p.raised].map(bytes));
    // On a page it is blue at rest, and focus on it can be seen without the growth.
    let light = |lit| {
        let [r, g, b] = ground(Look::Primary, lit, false);
        iced::Color::from_rgb8(r, g, b).relative_luminance() + 0.05
    };
    assert_eq!(ground(Look::Primary, false, false), bytes(p.accent));
    let hover = tokens::PRIMARY_HOVER.relative_luminance() + 0.05;
    assert!(light(true) / light(false) > 1.4 && light(true) / hover > 1.2);
}

#[test]
fn size_and_look_are_independent() {
    for (look, h) in [
        (Look::Plain, 24.),
        (Look::Text, 36.),
        (Look::Subtle, 24.),
        (Look::Solid, 24.),
        (Look::Primary, 44.),
    ] {
        for large in [true, false] {
            let control = Action {
                look,
                width: Some(170.),
                large,
            }
            .view("Go".into(), None, false, tokens::DARK, Some(()));
            let bounds = crate::input::layout_boxes(control)[0];
            assert_eq!(
                bounds.size(),
                iced::Size::new(170., if large { 49. } else { h })
            );
        }
    }
}

pub(crate) fn icon_label(icon: &str) -> &str {
    match icon {
        "x" => tr("Close"),
        "plus" => tr("Add"),
        "minus" => tr("Decrease"),
        "check" => tr("Confirm"),
        "ellipsis" | "ellipsis-vertical" | "more-horizontal" => tr("More actions"),
        "sliders-horizontal" => tr("Filter & sort"),
        "pencil" => tr("Edit"),
        "trash" | "trash-2" => tr("Remove"),
        "heart" => tr("Favorite"),
        "play" => tr("Play"),
        "pause" => tr("Pause"),
        "square" => tr("Stop"),
        "eye-off" => tr("Hide"),
        "eye" => tr("Show"),
        "download" => tr("Download"),
        "folder" | "folder-open" => tr("Choose folder"),
        "refresh-cw" => tr("Refresh"),
        "rotate-ccw" => tr("Reset"),
        "chevron-left" | "arrow-left" => tr("Back"),
        "chevron-right" | "arrow-right" => tr("Next"),
        "arrow-up" | "chevron-up" => tr("Move up"),
        "arrow-down" | "chevron-down" => tr("Move down"),
        "external-link" => tr("Open link"),
        "copy" => tr("Copy"),
        _ => tr("Action"),
    }
}
