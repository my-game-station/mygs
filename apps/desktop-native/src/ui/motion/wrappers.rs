use super::*;
pub fn animate<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    effect: Effect<'a>,
    lit: bool,
    enabled: bool,
    hover: Color,
) -> Element<'a, M> {
    Element::new(Motion {
        content: content.into(),
        effect,
        lit,
        enabled,
        hover,
        reduced: REDUCED.get(),
        hover_fraction: None,
        ink: None,
        dismiss: None,
        follow: None,
    })
}
pub fn layer<'a, M: 'a>(content: impl Into<Element<'a, M>>, effect: Effect<'a>) -> Element<'a, M> {
    animate(content, effect, true, false, Color::TRANSPARENT)
}

/// Chrome and cosmic-text round the baseline of a fractional line box
/// differently. Keep the CSS box unchanged while adjusting the ink.
pub fn baseline<'a, M: 'a>(content: impl Into<Element<'a, M>>, offset: f32) -> Element<'a, M> {
    layer(content, Effect::Baseline(offset))
}
/// `accent` says that its ground is the accent. The button style reads this fraction during
/// draw, after state has advanced on a redraw event. Disabled controls never acquire hover, but
/// one that is only busy for a moment still shows the focus it has.
pub fn control<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    accent: bool,
    lit: bool,
    enabled: bool,
    hover_fraction: std::rc::Rc<Cell<(f32, f32)>>,
) -> Element<'a, M> {
    Element::new(Motion {
        content: content.into(),
        effect: Effect::Shaped(tokens::RADIUS_CONTROL, accent),
        lit,
        enabled,
        hover: Color::TRANSPARENT,
        reduced: REDUCED.get(),
        ink: None,
        dismiss: None,
        follow: None,
        hover_fraction: Some(hover_fraction),
    })
}
/// Share the tab colour between the label and its SVG for one draw.
pub fn tab<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    ink: std::rc::Rc<Cell<Color>>,
    palette: tokens::Palette,
    active: bool,
    focused: bool,
    enabled: bool,
) -> Element<'a, M> {
    Element::new(Motion {
        content: content.into(),
        effect: Effect::Nav,
        lit: focused,
        enabled,
        hover: palette.accent.scale_alpha(0.1),
        reduced: REDUCED.get(),
        hover_fraction: None,
        ink: Some((ink, [palette.muted, palette.fg], active)),
        dismiss: None,
        follow: None,
    })
}
/// Only a press and release both outside the card dismiss a modal.
pub fn scrim<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    shown: bool,
    dismiss: Option<Box<dyn Fn() -> M + 'a>>,
) -> Element<'a, M> {
    Element::new(Motion {
        content: content.into(),
        effect: Effect::Scrim,
        lit: shown,
        enabled: false,
        hover: Color::TRANSPARENT,
        reduced: REDUCED.get(),
        hover_fraction: None,
        ink: None,
        dismiss,
        follow: None,
    })
}
/// An entry of a list whose entries come and go by themselves. iced keeps what is pressed by the
/// place in the list, also in a keyed column when as many come as go, so a release could press
/// the button of the entry that has moved there. `identity` is what the press is meant for.
pub fn entry<'a, M: 'a>(
    identity: impl std::hash::Hash,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    identity.hash(&mut hash);
    layer(content, Effect::Entry(hash.finish()))
}
/// Keeps the control with the focus key `key` fully in sight in the scroll area `content`,
/// from the first time it shows; `lit` says whether focus is drawn, so that it is brought back
/// after the mouse. The control carries its key as the id of a container.
pub fn follow<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    key: Option<String>,
    lit: bool,
) -> Element<'a, M> {
    Element::new(Motion {
        content: content.into(),
        effect: Effect::Follow,
        lit: true,
        enabled: false,
        hover: Color::TRANSPARENT,
        reduced: REDUCED.get(),
        hover_fraction: None,
        ink: None,
        dismiss: None,
        follow: key.map(|key| (key, lit)),
    })
}
