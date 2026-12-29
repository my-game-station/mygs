//! One notification (`ui/NotificationCard.svelte`), its icon (`ui/NotificationIcon.svelte`)
//! and its picture (`ui/NotificationThumb.svelte`). The list's cards are focus stops; the
//! caller passes which part is lit and the messages its parts send.
use crate::i18n::Language;
use crate::state::banners::{Action, Kind, Toast};
use crate::state::notices;
use crate::tokens::{self, Palette};

use crate::ui::cover::Art;
use iced::widget::{button, column, container, image, row, svg, text};
use iced::{Background, Border, ContentFit, Element, Length};

pub use crate::tokens::tone;

/// `NotificationIcon`: what it is about, or its warning or error sign.
pub fn icon<'a, M: 'a>(item: &Toast, size: f32, palette: Palette) -> Element<'a, M> {
    super::icon(notices::icon_name(item), size, tone(item.severity, palette)).into()
}

/// `NotificationThumb`: the game's cover, else the icon on a tile of its tone. `short` is
/// square, for a stack's head.
pub fn thumb<'a, M: 'a>(
    item: &Toast,
    cover: Option<&'a Art>,
    short: bool,
    palette: Palette,
) -> Element<'a, M> {
    let height = if short || cover.is_none() {
        tokens::NOTIFICATION_THUMB_WIDTH
    } else {
        tokens::NOTIFICATION_THUMB_HEIGHT
    };
    // An icon's tile is no picture.
    let corner = if cover.is_some() {
        tokens::art_corner(tokens::NOTIFICATION_THUMB_WIDTH, height)
    } else {
        tokens::RADIUS_CONTROL
    };
    let picture: Element<'a, M> = match cover {
        Some(Art::Image(handle) | Art::Icon(handle)) => image(handle.clone())
            .content_fit(if matches!(cover, Some(Art::Icon(_))) {
                ContentFit::Contain
            } else {
                ContentFit::Cover
            })
            .border_radius(corner)
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        // An icon standing in for the game's cover is drawn whole.
        Some(Art::Svg(handle)) => container(
            svg(handle.clone())
                .width(tokens::NOTIFICATION_THUMB_WIDTH)
                .height(tokens::NOTIFICATION_THUMB_WIDTH),
        )
        .center(Length::Fill)
        .into(),
        None => container(icon(item, tokens::TYPE_20, palette))
            .center(Length::Fill)
            .into(),
    };
    let ground = match cover {
        Some(Art::Icon(_) | Art::Svg(_)) => palette.raised,
        _ => tone(item.severity, palette).scale_alpha(0.16),
    };
    container(picture)
        .width(tokens::NOTIFICATION_THUMB_WIDTH)
        .height(height)
        .clip(true)
        .style(move |_| container::Style {
            background: Some(Background::Color(ground)),
            border: Border {
                radius: corner.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

/// The room beside a card's picture.
pub const ROOM: f32 = tokens::NOTIFICATION_PANEL_WIDTH
    - 2. * (tokens::TYPE_14 + tokens::LINE)
    - tokens::NOTIFICATION_THUMB_WIDTH
    - tokens::SPACE_3;

/// How much nearer the corner Dismiss is than the words, so that it is under the header's X.
pub const CORNER: f32 = tokens::TYPE_14 - tokens::SPACE_2;

/// `words` in at most two lines of `room`; what is left out ends in an ellipsis.
fn two_lines(words: &str, font: iced::Font, size: f32, room: f32) -> String {
    super::shorten(&super::words(words), |words| {
        super::measure(words, font, size, 1., room).height < 2.5 * size
    })
}

/// What one card shows.
pub struct CardView<'a> {
    pub item: &'a Toast,
    /// The game or kind the card is about.
    pub label: String,
    pub cover: Option<&'a Art>,
    /// A line inside a stack: no picture or name, the time follows the title.
    pub stacked: bool,
    /// "5 min ago" and the like.
    pub when: String,
    /// Lit: the card itself, its action, its Dismiss.
    pub lit: [bool; 3],
}

/// The messages a card's parts send, each wrapped by the caller (hover keys and the like).
pub struct CardParts<'a, M> {
    pub open: M,
    pub action: Option<Element<'a, M>>,
    pub dismiss: Option<Element<'a, M>>,
}

/// The action button of a card.
pub fn action_button<'a, M: Clone + 'static>(
    item: &Toast,
    language: Language,
    lit: bool,
    palette: Palette,
    on_press: M,
) -> Option<Element<'a, M>> {
    let action = item.action.as_ref()?;
    let label = notices::action_label(language, action);
    let button = answer(label, true, Length::Shrink, lit, palette, on_press);
    Some(button)
}

/// A question's answers, the safe one first, and the one at `main` filled: side by side when they fit in
/// `room`, else one under the other across it.
pub fn answers<'a, M: Clone + 'static>(
    labels: Vec<String>,
    main: usize,
    room: f32,
    lit: [bool; 2],
    palette: Palette,
    press: impl Fn(usize) -> M,
    wrap: impl Fn(usize, Element<'a, M>) -> Element<'a, M>,
) -> Element<'a, M> {
    let gap = tokens::SPACE_2;
    let line = super::button::side_by_side(&labels, tokens::TYPE_12, tokens::BUTTON_PAD, gap, room);
    let buttons = labels.into_iter().enumerate().map(|(i, label)| {
        let width = if line { Length::Shrink } else { Length::Fill };
        let lit = lit.get(i) == Some(&true);
        wrap(i, answer(label, i == main, width, lit, palette, press(i)))
    });
    if line {
        iced::widget::Row::with_children(buttons)
            .spacing(gap)
            .into()
    } else {
        iced::widget::Column::with_children(buttons)
            .spacing(gap)
            .width(room)
            .into()
    }
}

/// The look of a notification's button; the pointer only tints it.
pub(super) fn look(filled: bool, status: button::Status, p: Palette) -> button::Style {
    let over = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let ground = match (filled, over) {
        (true, false) => p.accent,
        (true, true) => tokens::PRIMARY_HOVER,
        (false, false) => p.raised,
        (false, true) => tokens::SECONDARY_HOVER,
    };
    button::Style {
        background: Some(ground.into()),
        text_color: if filled { p.on_accent } else { p.fg },
        border: Border::default().rounded(tokens::RADIUS_CONTROL),
        ..Default::default()
    }
}

/// The ground of a card or a banner, tinted under the pointer. Half way to `raised`, so that a
/// plain answer and a Dismiss under the pointer still stand out from it.
pub(super) fn ground(status: button::Status, p: Palette) -> iced::Color {
    if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        tokens::mix(p.raised, p.surface, 0.5)
    } else {
        p.surface
    }
}

/// A notification's button.
fn answer<'a, M: Clone + 'static>(
    label: String,
    filled: bool,
    width: Length,
    lit: bool,
    palette: Palette,
    on_press: M,
) -> Element<'a, M> {
    let words = container(
        text(super::words(label))
            .font(tokens::BUTTON)
            .size(tokens::TYPE_12)
            .line_height(iced::Pixels(tokens::TYPE_16))
            .shaping(text::Shaping::Advanced),
    )
    .center_x(width)
    .center_y(tokens::TEXT_ACTION_HEIGHT);
    let button = crate::accessibility::button(words)
        .padding([0., tokens::BUTTON_PAD])
        .on_press(on_press)
        .style(move |_, status| look(filled, status, palette));
    let effect = super::motion::Effect::Shaped(tokens::RADIUS_CONTROL, filled);
    super::motion::animate(button, effect, lit, true, iced::Color::TRANSPARENT)
}

/// Dismiss, in the card's top right corner; needs-you entries never have one.
pub fn dismiss_button<'a, M: Clone + 'static>(
    item: &Toast,
    lit: bool,
    palette: Palette,
    on_press: M,
) -> Option<Element<'a, M>> {
    (item.kind == Kind::Event).then(|| super::button::icon("x", false, lit, palette, on_press))
}

/// `NotificationCard`.
pub fn card<'a, M: Clone + 'static>(
    view: CardView<'a>,
    parts: CardParts<'a, M>,
    palette: Palette,
) -> Element<'a, M> {
    let item = view.item;
    let (title, detail) = match &item.action {
        Some(Action::Ask(ask)) => (&*ask.title, ask.body.as_deref().unwrap_or_default()),
        Some(Action::GroupJoin(_)) => (&*item.message, ""),
        _ => notices::split_message(&item.message),
    };
    let small = |words: String, font| {
        text(super::words(words))
            .size(tokens::TYPE_12)
            .font(font)
            .shaping(text::Shaping::Advanced)
            .line_height(iced::Pixels(tokens::TYPE_16))
            .color(palette.muted)
    };
    let when = row![
        small("·".into(), tokens::face(500)),
        small(view.when.clone(), tokens::face(500))
    ]
    .spacing(tokens::SPACE_2);
    let mut room = ROOM;
    if parts.dismiss.is_some() {
        room -= tokens::SPACE_10 - CORNER + tokens::SPACE_3;
    }
    // What stands beside the title keeps its place, however long the title is.
    let mut beside = 0.;
    if item.count > 1 {
        beside += tokens::SPACE_10;
    }
    if view.stacked {
        let when = format!("· {}", view.when);
        let line = super::measure(&when, tokens::face(500), tokens::TYPE_12, 1., f32::INFINITY);
        beside += line.width.ceil() + 2. * tokens::SPACE_2;
    }
    let title = two_lines(title, tokens::FONT_BOLD, tokens::TYPE_14, room - beside);
    let side = super::start(&title);
    let title = text(title)
        .size(tokens::TYPE_14)
        .font(tokens::FONT_BOLD)
        .line_height(iced::Pixels(tokens::TYPE_20))
        .shaping(text::Shaping::Advanced)
        .align_x(side)
        .color(palette.fg);
    let mut title_line = row![container(title).max_width(room - beside)]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    if item.count > 1 {
        title_line = title_line.push(super::badge::badge(
            item.count as usize,
            super::badge::Count::List,
            palette,
        ));
    }
    let mut body = column![].spacing(tokens::SEGMENT_GAP).width(Length::Fill);
    if view.stacked {
        title_line = title_line.push(when);
    } else {
        body = body.push(row![small(view.label, tokens::FONT_BOLD), when].spacing(tokens::SPACE_2));
    }
    body = body.push(title_line);
    if !detail.is_empty() {
        body = body.push(
            text(two_lines(detail, tokens::FONT, tokens::TYPE_12, room))
                .line_height(iced::Pixels(tokens::BUTTON_ICON))
                .shaping(text::Shaping::Advanced)
                .align_x(super::start(detail))
                .size(tokens::TYPE_12)
                .color(palette.muted),
        );
    }
    if let Some(action) = parts.action {
        body = body.push(container(action).padding(iced::Padding {
            top: tokens::SPACE_2,
            ..iced::Padding::ZERO
        }));
    }
    let mut words = row![].spacing(tokens::SPACE_3);
    if !view.stacked {
        words = words.push(thumb(item, view.cover, false, palette));
    }
    let alone = parts.dismiss.is_none();
    let words = container(words.push(body)).padding(iced::Padding {
        top: CORNER,
        right: if alone { CORNER } else { 0. },
        ..iced::Padding::ZERO
    });
    let line = row![words].extend(parts.dismiss).spacing(tokens::SPACE_3);
    let needs = item.kind == Kind::NeedsOwner;
    let lit = view.lit[0];
    let stacked = view.stacked;
    let card = button(line)
        .padding(if stacked {
            iced::Padding {
                top: tokens::UTILITY_GAP - CORNER,
                bottom: tokens::UTILITY_GAP,
                left: tokens::DEVICE_ICON_HOST,
                right: 0.,
            }
        } else {
            let edge = tokens::TYPE_14 + tokens::LINE;
            iced::Padding::new(edge)
                .top(edge - CORNER)
                .right(edge - CORNER)
        })
        .width(Length::Fill)
        .on_press(parts.open.clone())
        .style(move |_, status| {
            let ground = ground(status, palette);
            let bare = stacked && ground == palette.surface;
            button::Style {
                background: (!bare).then_some(ground.into()),
                text_color: palette.fg,
                border: Border {
                    radius: tokens::RADIUS_CARD.into(),
                    color: palette.accent,
                    width: if needs && !stacked {
                        tokens::NEEDS_YOU_EDGE
                    } else {
                        0.
                    },
                },
                ..Default::default()
            }
        });
    let semantic = crate::accessibility::enabled().then(|| {
        (
            crate::accessibility::Spec::button(&item.message, true),
            crate::accessibility::Actions::click(Some(parts.open)),
        )
    });
    let card = super::motion::animate(
        card,
        super::motion::Effect::Shaped(tokens::RADIUS_CARD, false),
        lit,
        true,
        iced::Color::TRANSPARENT,
    );
    crate::accessibility::control(card, semantic)
}

#[cfg(test)]
#[test]
fn the_pointer_tints_a_notification_and_its_buttons() {
    use crate::state::banners::Severity;
    use crate::test_support::Stage;
    use iced::mouse::Cursor;
    let item = Toast {
        about: None,
        id: String::new(),
        message: "Ready".into(),
        kind: Kind::Event,
        severity: Severity::Info,
        count: 1,
        action: Some(Action::OpenGame("fixture".into())),
        time: 0.,
        host_id: None,
    };
    let draw = |name: &str| -> Element<'_, ()> {
        let p = tokens::DARK;
        let view = CardView {
            item: &item,
            label: "MyGS".into(),
            cover: None,
            stacked: false,
            when: "Just now".into(),
            lit: [false; 3],
        };
        let parts = CardParts {
            open: (),
            action: None,
            dismiss: None,
        };
        match name {
            "card" => card(view, parts, p),
            "toast" => super::banner::banner(&item, p, (), |_| (), (), None, Language::En),
            _ => answer("Allow".into(), name == "filled", Length::Fill, false, p, ()),
        }
    };
    for name in ["card", "toast", "filled", "plain"] {
        let mut stage = Stage::new(iced::Size::new(400., 60.));
        // On the ground of each, beside its words.
        let mut at = |cursor| {
            let shot = stage.frame(draw(name), &[0.], None, cursor, &mut []);
            *shot.0.get_pixel(200, 5)
        };
        let away = at(Cursor::Unavailable);
        let over = at(Cursor::Available(iced::Point::new(200., 5.)));
        assert_ne!(away, over, "{name}");
    }
}

#[test]
fn notification_actions_keep_the_compact_height() {
    use crate::state::banners::Severity;
    let mut item = Toast {
        about: None,
        id: String::new(),
        message: "Ready".into(),
        kind: Kind::NeedsOwner,
        severity: Severity::Info,
        count: 1,
        action: Some(Action::OpenGame("fixture".into())),
        time: 0.,
        host_id: None,
    };
    for focused in [false, true] {
        let button = action_button(&item, Language::En, focused, tokens::DARK, ()).unwrap();
        assert_eq!(crate::input::layout_boxes(button)[0].height, 36.);
    }
    item.action = None;
    assert!(action_button(&item, Language::En, false, tokens::DARK, ()).is_none());
}
