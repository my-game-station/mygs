//! One store account in the bar: its picture, or its name's initials, with the store's mark on
//! the lower corner and a dot on the upper one when it needs its person.
use crate::state::stores::{AccountView, Status};
use crate::tokens::{self, Palette};
use crate::ui::{self, cover::Art};
use iced::widget::{container, image, stack, text};
use iced::{Border, Color, Element};

fn disc<'a, M: 'a>(
    content: Element<'a, M>,
    size: f32,
    ground: Color,
    edge: Option<Color>,
) -> Element<'a, M> {
    container(content)
        .center(size)
        .style(move |_| container::Style {
            background: Some(ground.into()),
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                width: edge.map_or(0., |_| 2. * tokens::LINE),
                color: edge.unwrap_or(Color::TRANSPARENT),
            },
            ..Default::default()
        })
        .into()
}

/// Nobody is signed in.
pub fn nobody<'a, M: 'a>(strength: f32, p: Palette) -> Element<'a, M> {
    let icon = ui::icon(
        "user-round",
        tokens::BUTTON_ICON,
        p.muted.scale_alpha(strength),
    );
    disc(
        icon.into(),
        tokens::BAR_AVATAR,
        p.raised.scale_alpha(strength),
        None,
    )
}

/// The way to one more account.
pub fn add<'a, M: 'a>(strength: f32, p: Palette) -> Element<'a, M> {
    let icon = ui::icon("plus", tokens::TYPE_16, p.muted.scale_alpha(strength));
    disc(
        icon.into(),
        tokens::BAR_AVATAR,
        p.raised.scale_alpha(strength),
        None,
    )
}

/// What the dot says, if there is one.
pub fn needs(view: &AccountView, p: Palette) -> Option<Color> {
    if view.status == Status::NeedsSignIn {
        Some(p.warn)
    } else {
        (!view.problem.is_empty()).then_some(p.danger)
    }
}

/// How an avatar stands in the bar.
#[derive(Clone, Copy)]
pub struct Shown {
    /// Under another one: its letters would only be cut.
    pub covered: bool,
    /// Fainter while a window has the presses.
    pub strength: f32,
}

pub fn avatar<'a, M: 'a>(
    view: &AccountView,
    picture: Option<&Art>,
    shown: Shown,
    p: Palette,
) -> Element<'a, M> {
    let size = tokens::BAR_AVATAR;
    let faint = |ink: Color| ink.scale_alpha(shown.strength);
    let main: Element<'a, M> = if let Some(Art::Image(handle)) = picture {
        image(handle.clone())
            .width(size)
            .height(size)
            .opacity(shown.strength)
            .border_radius(tokens::RADIUS_ROUND)
            .into()
    } else {
        let initials = if shown.covered {
            String::new()
        } else {
            ui::card::initials(&view.title)
        };
        let initials = text(initials)
            .size(tokens::TYPE_14)
            .font(tokens::FONT_BOLD)
            .color(faint(p.fg));
        disc(initials.into(), size, faint(p.line), None)
    };
    let mark = ui::cover::source_mark(&view.logo, tokens::TYPE_11).opacity(shown.strength);
    let badge = disc(mark.into(), tokens::BAR_BADGE, p.bg, None);
    let mut layers = stack![main, container(badge).align_right(size).align_bottom(size)];
    if let Some(ink) = needs(view, p) {
        let dot = disc(
            iced::widget::Space::new().into(),
            tokens::TYPE_12,
            faint(ink),
            Some(p.bg),
        );
        layers = layers.push(container(dot).align_right(size));
    }
    layers.into()
}

/// The gap that parts an avatar from the one it lies on.
pub fn edge<'a, M: 'a>(p: Palette) -> Element<'a, M> {
    let empty = iced::widget::Space::new().into();
    disc(
        empty,
        tokens::BAR_AVATAR + 2. * tokens::SEGMENT_GAP,
        p.bg,
        None,
    )
}
