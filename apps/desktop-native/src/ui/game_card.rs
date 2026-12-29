//! What the Store shows: its categories, a cover with its platform, a chip of its filter, a
//! game's logo and wide picture, and the cards and panels of a game's and a recomp's page.
use super::cover::{self, Art};
use super::entry;
use super::row::clipped;
use crate::state::platforms;
use crate::tokens::{self, Palette};
use iced::widget::{Space, button, column, container, image, row, stack, svg, text};
use iced::{Alignment, Border, Color, ContentFit, Degrees, Element, Length, Size};

fn words(label: &str, size: f32, font: iced::Font) -> f32 {
    let line = tokens::TITLE_HEIGHT;
    super::measure(label, font, size, line, f32::INFINITY).width
}

/// How wide `chip` is.
pub fn chip_width(label: &str, platform: Option<&str>) -> f32 {
    let mark = platform.and_then(platforms::mark);
    let mark = mark.map_or(0., |_| tokens::PLATFORM_MARK + tokens::SPACE_2);
    (words(label, tokens::TYPE_14, tokens::FONT_BOLD) + mark + 2. * tokens::SPACE_3).ceil()
}

/// One of several of which one is on; a platform has its drawing.
pub fn chip<'a, M: Clone + 'static>(
    label: String,
    platform: Option<&str>,
    on: bool,
    lit: bool,
    p: Palette,
    press: M,
) -> Element<'a, M> {
    let width = chip_width(&label, platform);
    let press = Some(press);
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            selected: Some(on),
            ..crate::accessibility::Spec::button(&label, true)
        },
        &press,
    );
    let mark = platform.and_then(|name| drawing(name, tokens::PLATFORM_MARK, on));
    let content = row![]
        .push(mark)
        .push(
            text(label)
                .size(tokens::TYPE_14)
                .font(tokens::FONT_BOLD)
                .shaping(text::Shaping::Advanced)
                .wrapping(text::Wrapping::None)
                .color(if on { p.fg } else { p.muted }),
        )
        .spacing(tokens::SPACE_2)
        .align_y(Alignment::Center);
    let control = button(
        container(content)
            .center_x(width)
            .center_y(tokens::CHIP_HEIGHT),
    )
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
        border: Border::default().rounded(tokens::RADIUS_CONTROL),
        ..Default::default()
    });
    crate::accessibility::control(crate::input::grow(control, lit), semantic)
}

/// A platform's drawing, in its own colours or without; none for one that has none.
pub fn drawing<'a, M: 'a>(name: &str, size: f32, colour: bool) -> Option<Element<'a, M>> {
    let (drawing, _) = platforms::mark(name)?;
    let handle = crate::icons::platform(drawing, colour)?;
    Some(svg(handle).width(size).height(size).into())
}

/// A platform's logo where its name is not beside it, `height` high: its lettering if it has one.
pub fn platform_logo<'a, M: 'a>(name: &str, height: f32, colour: bool) -> Option<Element<'a, M>> {
    let Some((wide, by)) = platforms::wide(name) else {
        return drawing(name, height, colour);
    };
    let handle = crate::icons::platform(wide, colour)?;
    Some(svg(handle).width(height * by).height(height).into())
}

/// A platform on a card: its logo and few letters, or its name where it has no drawing.
pub fn platform<'a, M: 'a>(name: &str, colour: bool, ground: Color, p: Palette) -> Element<'a, M> {
    let letters = platforms::mark(name).map_or(name, |(_, letters)| letters);
    let letters = (!letters.is_empty()).then(|| {
        text(letters.to_owned())
            .size(tokens::TYPE_12)
            .font(tokens::face(750))
            .shaping(text::Shaping::Advanced)
            .wrapping(text::Wrapping::None)
            .color(p.fg)
    });
    let content = row![]
        .push(platform_logo(name, tokens::PLATFORM_MARK, colour))
        .push(letters)
        .spacing(tokens::SPACE_1 * 1.5)
        .align_y(Alignment::Center);
    let mark = container(content)
        .padding([0., tokens::SPACE_2])
        .center_y(tokens::PLATFORM_HEIGHT)
        .style(move |_| container::Style {
            background: Some(ground.into()),
            border: Border::default().rounded(tokens::RADIUS_CONTROL),
            ..Default::default()
        });
    mark.into()
}

/// One of the front's large buttons, in its own colours with its drawing large behind the words.
pub fn category<'a, M: Clone + 'static>(
    label: String,
    icon: &'static str,
    colours: [Color; 2],
    width: f32,
    lifted: bool,
    press: M,
) -> Element<'a, M> {
    let ink = tokens::DARK.fg;
    let press = Some(press);
    let semantic =
        crate::accessibility::press(|| crate::accessibility::Spec::button(&label, true), &press);
    // Where the words have the room for it.
    let large = width > tokens::CATEGORY_WIDE;
    let (size, font, icon_size, pad) = if large {
        (
            tokens::TYPE_20,
            tokens::TITLE,
            tokens::CATEGORY_ICON,
            tokens::SPACE_5,
        )
    } else {
        (
            tokens::TYPE_14,
            tokens::BUTTON,
            tokens::SPACE_6,
            tokens::SPACE_3,
        )
    };
    let words = row![
        super::icon(icon, icon_size, ink),
        text(label)
            .size(size)
            .font(font)
            .shaping(text::Shaping::Advanced)
            .wrapping(text::Wrapping::None)
            .color(ink),
    ]
    .spacing(if large {
        tokens::SPACE_3
    } else {
        tokens::SPACE_2
    })
    .align_y(Alignment::Center);
    let behind = large.then(|| {
        let size = tokens::CATEGORY_GHOST;
        let drawing = svg(crate::icons::known(icon)).width(size).height(size);
        let drawing = drawing
            .style(move |_, _| svg::Style { color: Some(ink) })
            .opacity(0.14_f32);
        container(drawing)
            .width(width)
            .height(tokens::STORE_CATEGORY)
            .padding([0., tokens::SPACE_2])
            .align_x(iced::alignment::Horizontal::Right)
            .align_y(iced::alignment::Vertical::Center)
    });
    let [from, to] = colours;
    let ground = iced::gradient::Linear::new(super::slant(110.))
        .add_stop(0., from)
        .add_stop(1., to);
    let face = stack![].push(behind).push(
        container(words)
            .width(width)
            .padding([0., pad])
            .center_y(tokens::STORE_CATEGORY),
    );
    let button = button(face)
        .padding(0)
        .on_press_maybe(press)
        .style(move |_, _| button::Style {
            background: Some(ground.into()),
            border: Border::default().rounded(tokens::RADIUS_CARD),
            ..Default::default()
        });
    let button = super::motion::animate(
        button,
        super::motion::Effect::Card,
        lifted,
        false,
        Color::TRANSPARENT,
    );
    crate::accessibility::control(button, semantic)
}

/// A round button of a page's first line.
pub fn round<'a, M: Clone + 'static>(
    icon: &'static str,
    name: String,
    on: bool,
    lit: bool,
    p: Palette,
    press: M,
) -> Element<'a, M> {
    let press = Some(press);
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            selected: Some(on),
            ..crate::accessibility::Spec::button(&name, true)
        },
        &press,
    );
    let ink = if on || lit { p.fg } else { p.muted };
    let content = container(super::icon(icon, tokens::ICON, ink)).center(tokens::TOOL_SIZE);
    let button = button(content)
        .padding(0)
        .on_press_maybe(press)
        .style(move |_, _| button::Style {
            background: Some(if on { p.accent_soft } else { tokens::FLOAT }.into()),
            border: Border {
                color: tokens::FLOAT_EDGE,
                width: tokens::LINE,
                radius: tokens::RADIUS_ROUND.into(),
            },
            ..Default::default()
        });
    let button = super::motion::animate(
        button,
        super::motion::Effect::Shaped(tokens::RADIUS_ROUND, on),
        lit,
        true,
        Color::TRANSPARENT,
    );
    crate::accessibility::control(button, semantic)
}

/// A category's drawing on its colours, flying: a page without anything in it.
pub fn emblem<'a, M: 'a>(icon: &'static str, [from, to]: [Color; 2]) -> Element<'a, M> {
    let ground = iced::gradient::Linear::new(super::slant(130.))
        .add_stop(0., from)
        .add_stop(1., to);
    let icon = super::icon(icon, tokens::EMBLEM / 2., tokens::DARK.fg);
    let face = container(icon)
        .center(tokens::EMBLEM)
        .style(move |_| container::Style {
            background: Some(ground.into()),
            border: Border::default().rounded(tokens::RADIUS_CARD),
            ..Default::default()
        });
    super::motion::layer(face, super::motion::Effect::Card)
}

/// A card as wide as its place, which flies while it is `lifted`.
fn lying<'a, M: Clone + 'static>(
    content: Element<'a, M>,
    height: f32,
    lifted: bool,
    p: Palette,
    press: Option<M>,
) -> Element<'a, M> {
    let content = container(content).padding([0., tokens::SPACE_4]);
    let card = button(content.center_y(Length::Fill))
        .padding(0)
        .width(Length::Fill)
        .height(height)
        .on_press_maybe(press)
        .style(move |_, _| button::Style {
            background: Some(p.surface.into()),
            border: Border::default().rounded(tokens::RADIUS_CARD),
            ..Default::default()
        });
    let effect = super::motion::Effect::Card;
    super::motion::animate(card, effect, lifted, false, Color::TRANSPARENT)
}

/// A line to a category from a game's page: its drawing, its name and what is there.
pub fn way<'a, M: Clone + 'static>(
    icon: &'static str,
    colours: [Color; 2],
    (name, state): (String, String),
    lifted: bool,
    p: Palette,
    press: M,
) -> Element<'a, M> {
    let press = Some(press);
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            value: Some(state.clone()),
            ..crate::accessibility::Spec::button(&name, true)
        },
        &press,
    );
    let [from, to] = colours;
    let ground = iced::gradient::Linear::new(super::slant(130.))
        .add_stop(0., from)
        .add_stop(1., to);
    let icon = container(super::icon(icon, tokens::ICON, tokens::DARK.fg))
        .center(tokens::SPACE_10)
        .style(move |_| container::Style {
            background: Some(ground.into()),
            border: Border::default().rounded(tokens::RADIUS_CONTROL),
            ..Default::default()
        });
    let words = column![
        clipped(name, tokens::TYPE_16, tokens::TITLE, p.fg),
        clipped(state, tokens::TYPE_12, tokens::FONT, p.muted),
    ];
    let content = row![icon, words]
        .spacing(tokens::SPACE_4)
        .align_y(Alignment::Center);
    let card = lying(content.into(), tokens::WAY_HEIGHT, lifted, p, press);
    crate::accessibility::control(card, semantic)
}

/// How high a card of this width is.
pub fn height(width: f32) -> f32 {
    width / tokens::TILE_ASPECT + tokens::SPACE_2 + tokens::FIELD_LINE
}

pub struct GameCard<'a, M> {
    pub art: Option<&'a Art>,
    /// What stands in the middle where there is no cover: its name.
    pub mark: Option<Element<'a, M>>,
    pub name: String,
    pub platform: Option<String>,
    pub width: f32,
    pub lit: bool,
    /// Focused, or under the pointer: it flies, and its platform has its colours.
    pub lifted: bool,
}

/// A cover with its name under it and its platform at the bottom.
pub fn game<'a, M: Clone + 'static>(view: GameCard<'a, M>, p: Palette, press: M) -> Element<'a, M> {
    let press = Some(press);
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            value: Some(view.platform.clone().unwrap_or_default()),
            ..crate::accessibility::Spec::button(&view.name, true)
        },
        &press,
    );
    let tall = view.width / tokens::TILE_ASPECT;
    let platform = view.platform.map(|name| {
        let room = view.width - 2. * tokens::UTILITY_GAP - 2. * tokens::SPACE_2 - tokens::SPACE_1;
        let name = super::elide(&name, tokens::face(750), tokens::TYPE_12, room);
        platform(&name, view.lifted, tokens::PLATFORM_GROUND, tokens::DARK)
    });
    let platform = container(column![].push(platform))
        .padding(tokens::UTILITY_GAP)
        .width(view.width)
        .height(tall)
        .align_y(iced::alignment::Vertical::Bottom);
    let mark = view
        .mark
        .map(|mark| container(mark).center_x(view.width).center_y(tall));
    let face = stack![cover::cover::<M>(view.art, &view.name, view.width, p)]
        .push(mark)
        .push(platform);
    let face = super::motion::animate(
        face,
        super::motion::Effect::Tile,
        view.lifted,
        false,
        Color::TRANSPARENT,
    );
    let caption = clipped(view.name, tokens::TYPE_14, tokens::CAPTION_FONT, p.fg);
    let card = column![face, container(caption).padding([0., tokens::SEGMENT_GAP])]
        .spacing(tokens::SPACE_2)
        .width(view.width)
        .height(height(view.width));
    let card = super::motion::animate::<M>(
        card,
        super::motion::Effect::GridFocus,
        view.lit,
        false,
        Color::TRANSPARENT,
    );
    crate::accessibility::control(
        button(card)
            .padding(0)
            .on_press_maybe(press)
            .style(|_, _| button::Style::default())
            .into(),
        semantic,
    )
}

/// A game's logo in its box, or its name where it has none.
pub fn logo<'a, M: 'a>(art: Option<&Art>, name: String, size: Size, p: Palette) -> Element<'a, M> {
    let picture = match art {
        Some(Art::Image(handle) | Art::Icon(handle)) => {
            image(handle.clone()).content_fit(ContentFit::Contain)
        }
        _ => {
            let side = super::start(&name);
            let font = super::display(&name);
            let name = text(super::words(name))
                .size(tokens::TYPE_28)
                .align_x(side)
                .font(font)
                .shaping(text::Shaping::Advanced)
                .wrapping(text::Wrapping::WordOrGlyph)
                .color(p.fg);
            return container(name).max_width(size.width).into();
        }
    };
    // It stands where a line starts, however wide it is.
    container(picture.height(size.height))
        .max_width(size.width)
        .height(size.height)
        .into()
}

/// A wide picture that darkens to where the words stand.
fn wide<'a, M: 'a>(art: &Art, corner: f32, fade: [Color; 3], angle: Degrees) -> Element<'a, M> {
    let (Art::Image(handle) | Art::Icon(handle)) = art else {
        return Space::new().into();
    };
    let [from, middle, to] = fade;
    let fade = iced::gradient::Linear::new(angle)
        .add_stop(0., from)
        .add_stop(0.45, middle)
        .add_stop(1., to);
    // Cut to its box, and with corners to them: a picture that fills it is drawn beyond it.
    let cut = if corner > 0. {
        super::motion::Effect::Portrait
    } else {
        super::motion::Effect::Artwork
    };
    let picture = super::motion::layer(
        image(handle.clone())
            .content_fit(ContentFit::Cover)
            .border_radius(corner)
            .width(Length::Fill)
            .height(Length::Fill),
        cut,
    );
    stack![
        picture,
        container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(fade.into()),
                border: Border::default().rounded(corner),
                ..Default::default()
            })
    ]
    .into()
}

/// A game's wide picture behind its page.
pub fn backdrop<'a, M: 'a>(art: &Art) -> Element<'a, M> {
    let ground = tokens::GROUND;
    let fade = [0.62, 0.9, 0.97].map(|alpha| ground.scale_alpha(alpha));
    wide(art, 0., fade, Degrees(180.))
}

/// One of a page's pictures, cut to its box.
pub fn picture<'a, M: 'a>(art: &Art, height: f32) -> Element<'a, M> {
    let clear = [Color::TRANSPARENT; 3];
    container(wide(art, tokens::RADIUS_CONTROL, clear, Degrees(0.)))
        .width(Length::Fill)
        .height(height)
        .into()
}

/// A few words on a soft ground.
pub fn tag<'a, M: 'a>(label: String, ink: Color) -> Element<'a, M> {
    container(
        text(label)
            .size(tokens::TYPE_12)
            .font(tokens::face(650))
            .shaping(text::Shaping::Advanced)
            .wrapping(text::Wrapping::None)
            .color(ink),
    )
    .padding([0., tokens::SPACE_2])
    .center_y(tokens::SPACE_6)
    .style(|_| container::Style {
        background: Some(tokens::SECTION_COUNT.into()),
        border: Border::default().rounded(tokens::SPACE_2),
        ..Default::default()
    })
    .into()
}

/// One recomp among those for its game: press it for its page.
pub struct Recomp<'a> {
    pub art: Option<&'a Art>,
    pub icon: &'static str,
    pub name: String,
    pub by: String,
    pub platform: Option<String>,
    /// An icon and what it stands for: stars, date and size, those that are known.
    pub facts: Vec<(&'static str, String)>,
    /// What runs on it, or that it is installed; else some of its features.
    pub state: Option<String>,
    pub features: Vec<String>,
    pub lifted: bool,
}

pub fn recomp<'a, M: Clone + 'static>(view: Recomp<'_>, p: Palette, press: M) -> Element<'a, M> {
    let size = Size::new(tokens::ENTRY_ICON, tokens::ENTRY_ICON);
    let press = Some(press);
    let semantic = crate::accessibility::press(
        || {
            let facts = view.facts.iter().map(|(_, fact)| fact.clone());
            let more = [view.platform.clone(), view.state.clone()];
            let facts: Vec<_> = more.into_iter().flatten().chain(facts).collect();
            crate::accessibility::Spec {
                value: Some(facts.join(", ")),
                ..crate::accessibility::Spec::button(&view.name, true)
            }
        },
        &press,
    );
    let name = column![
        super::row::ellipsis(view.name, tokens::TYPE_20, tokens::TITLE, p.fg),
        super::row::ellipsis(view.by, tokens::TYPE_12, tokens::FONT, p.muted),
    ]
    .width(Length::Fill);
    let platform = view
        .platform
        .map(|name| platform(&name, view.lifted, tokens::SECTION_COUNT, p));
    let title = row![entry::picture(view.art, view.icon, size, p), name]
        .push(platform)
        .spacing(tokens::SPACE_3)
        .align_y(Alignment::Center);
    let facts = view.facts.into_iter().map(|(icon, fact)| {
        row![
            super::icon(icon, tokens::TYPE_14, p.muted),
            text(fact)
                .size(tokens::TYPE_12)
                .shaping(text::Shaping::Advanced)
                .wrapping(text::Wrapping::None)
                .color(p.muted)
        ]
        .spacing(tokens::SPACE_1 * 1.5)
        .align_y(Alignment::Center)
        .into()
    });
    let tags = match view.state {
        Some(state) => vec![state],
        None => view.features,
    };
    // What has no room on its one line goes whole.
    let line = |content: Element<'a, M>, height: f32| {
        container(content)
            .height(height)
            .width(Length::Fill)
            .clip(true)
    };
    let facts = row(facts)
        .spacing(tokens::SPACE_4)
        .wrap()
        .vertical_spacing(tokens::SPACE_4);
    let tags = row(tags.into_iter().map(|t| tag(t, p.fg)))
        .spacing(tokens::SPACE_2)
        .wrap()
        .vertical_spacing(tokens::SPACE_4);
    let content = column![
        title,
        line(facts.into(), tokens::TYPE_16),
        line(tags.into(), tokens::SPACE_6),
    ]
    .spacing(tokens::SPACE_3);
    let card = lying(content.into(), tokens::RECOMP_HEIGHT, view.lifted, p, press);
    crate::accessibility::control(card, semantic)
}

/// A recomp, emulator or extension in a list: its picture fills the card's start, round with it
/// and straight beside the words.
pub struct AddOn<'a> {
    pub art: Option<&'a Art>,
    /// Its type's, where it has no picture.
    pub icon: &'static str,
    pub name: String,
    /// The game it is for, else what it does.
    pub about: String,
    pub platform: Option<String>,
    pub kind: String,
    /// What runs on it, or that it is installed.
    pub state: Option<String>,
    pub lifted: bool,
    /// The words are on the picture's left (Arabic).
    pub mirrored: bool,
}

pub fn add_on<'a, M: Clone + 'static>(view: AddOn<'_>, p: Palette, press: M) -> Element<'a, M> {
    let press = Some(press);
    let semantic = crate::accessibility::press(
        || {
            let more = [view.platform.clone(), view.state.clone()];
            let facts = [view.about.clone(), view.kind.clone()];
            let facts = facts.into_iter().chain(more.into_iter().flatten());
            let facts: Vec<_> = facts.filter(|fact| !fact.is_empty()).collect();
            crate::accessibility::Spec {
                value: Some(facts.join(", ")),
                ..crate::accessibility::Spec::button(&view.name, true)
            }
        },
        &press,
    );
    let round = tokens::RADIUS_CARD;
    let mark = tokens::STORE_MARK;
    let picture: Element<'a, M> = match view.art {
        Some(Art::Image(handle)) => super::start_picture::StartPicture {
            handle: handle.clone(),
            corner: round,
            mirrored: view.mirrored,
        }
        .into(),
        Some(Art::Icon(handle)) => image(handle.clone())
            .content_fit(ContentFit::Contain)
            .width(mark)
            .height(mark)
            .into(),
        Some(Art::Svg(handle)) => svg(handle.clone()).width(mark).height(mark).into(),
        None => super::icon(view.icon, mark / 2., p.muted).into(),
    };
    let radius = if view.mirrored {
        iced::border::Radius::default().right(round)
    } else {
        iced::border::Radius::default().left(round)
    };
    let picture = container(picture)
        .center(tokens::ADD_ON_HEIGHT)
        .style(move |_| container::Style {
            background: Some(tokens::ADD_ON_PICTURE.into()),
            border: Border::default().rounded(radius),
            ..Default::default()
        });
    let small = |words: String| {
        text(words)
            .size(tokens::TYPE_12)
            .shaping(text::Shaping::Advanced)
            .wrapping(text::Wrapping::None)
            .color(p.muted)
    };
    let logo = view.platform.map(|name| {
        let logo = platform_logo(&name, tokens::TYPE_16, view.lifted);
        logo.unwrap_or_else(|| small(name).into())
    });
    let facts = row![]
        .push(logo)
        .push(small(view.kind))
        .push(view.state.map(|state| tag(state, p.fg)))
        .spacing(tokens::SPACE_3)
        .height(tokens::SPACE_6)
        .align_y(Alignment::Center);
    let words = column![
        super::row::ellipsis(view.name, tokens::TYPE_16, tokens::TITLE, p.fg),
        super::row::ellipsis(view.about, tokens::TYPE_14, tokens::FONT, p.muted),
        Space::new().height(Length::Fill),
        container(facts).width(Length::Fill).clip(true),
    ]
    .padding([tokens::SPACE_3, tokens::SPACE_4])
    .width(Length::Fill);
    let ground = if view.lifted {
        tokens::mix(p.accent, p.surface, tokens::FOCUS_TINT.a)
    } else {
        tokens::ADD_ON_GROUND
    };
    let card = button(row![picture, words])
        .padding(0)
        .width(Length::Fill)
        .height(tokens::ADD_ON_HEIGHT)
        .on_press_maybe(press)
        .style(move |_, _| button::Style {
            background: Some(ground.into()),
            border: Border::default().rounded(round),
            ..Default::default()
        });
    let effect = super::motion::Effect::Card;
    let card = super::motion::animate(card, effect, view.lifted, false, Color::TRANSPARENT);
    crate::accessibility::control(card, semantic)
}

/// A panel of a page, with its heading.
pub fn panel<'a, M: 'a>(
    title: Option<String>,
    content: Element<'a, M>,
    p: Palette,
) -> Element<'a, M> {
    let title = title.map(|words| {
        let words = text(words)
            .size(tokens::TYPE_16)
            .font(tokens::TITLE)
            .shaping(text::Shaping::Advanced)
            .color(p.fg);
        crate::accessibility::mark(words.into(), || crate::accessibility::Spec::heading(2))
    });
    container(column![].push(title).push(content).spacing(tokens::SPACE_3))
        .padding([tokens::SPACE_4, tokens::SPACE_5])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(p.surface.scale_alpha(0.86).into()),
            border: Border::default().rounded(tokens::RADIUS_CARD),
            ..Default::default()
        })
        .into()
}

/// Facts side by side in one panel: what it is, small, and how much, large.
pub fn stats<'a, M: 'a>(facts: Vec<(String, String)>, p: Palette) -> Element<'a, M> {
    let facts = facts.into_iter().map(|(name, value)| {
        column![
            clipped(name, tokens::TYPE_12, tokens::FONT, p.muted),
            clipped(value, tokens::TYPE_20, tokens::TITLE, p.fg),
        ]
        .spacing(tokens::SPACE_1)
        .width(Length::Fill)
        .into()
    });
    panel(None, row(facts).spacing(tokens::SPACE_4).into(), p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::layout_boxes;

    #[test]
    fn a_card_keeps_its_size_whatever_is_missing() {
        let art = Art::Image(image::Handle::from_rgba(2, 1, vec![255; 8]));
        let size = |art: Option<&Art>, name: &str, platform: Option<&str>| {
            let view = GameCard {
                art,
                mark: art
                    .is_none()
                    .then(|| Space::new().width(56.).height(56.).into()),
                name: name.into(),
                platform: platform.map(str::to_owned),
                width: 160.,
                lit: false,
                lifted: false,
            };
            layout_boxes(game(view, tokens::DARK, ()))[0].size()
        };
        let plain = Size::new(160., height(160.));
        let long = "A very long name of a game that never ends";
        assert_eq!(size(None, "A", None), plain);
        assert_eq!(size(Some(&art), long, Some(long)), plain);
        assert_eq!(size(Some(&art), long, Some("Game Boy Advance")), plain);
    }

    #[test]
    fn a_recomps_card_keeps_its_height_with_many_features() {
        let boxes = |n: usize| {
            let view = Recomp {
                art: None,
                icon: "cpu",
                name: "Name".into(),
                by: "by Someone".into(),
                platform: Some("Xbox 360".into()),
                facts: vec![("star", "12345".into()); n],
                state: None,
                features: vec!["A long feature".into(); n],
                lifted: false,
            };
            let card = container(recomp(view, tokens::DARK, ())).width(tokens::ENTRY_WIDTH);
            layout_boxes(card.into())[0].height
        };
        assert_eq!([boxes(0), boxes(12)], [tokens::RECOMP_HEIGHT; 2]);
    }

    #[test]
    fn an_add_ons_card_keeps_its_size_whatever_it_has() {
        let handle = image::Handle::from_rgba(2, 2, vec![255; 16]);
        let arts = [
            None,
            Some(Art::Image(handle.clone())),
            Some(Art::Icon(handle)),
        ];
        for (art, long) in arts.iter().flat_map(|art| [(art, 1), (art, 40)]) {
            let view = AddOn {
                art: art.as_ref(),
                icon: "recomps",
                name: "Name ".repeat(long),
                about: "A game ".repeat(long),
                platform: Some("A platform ".repeat(long)),
                kind: "Recomp".into(),
                state: Some("Installed ".repeat(long)),
                lifted: long > 1,
                mirrored: false,
            };
            let card = container(add_on(view, tokens::DARK, ())).width(tokens::ENTRY_WIDTH);
            let size = Size::new(tokens::ENTRY_WIDTH, tokens::ADD_ON_HEIGHT);
            assert_eq!(layout_boxes(card.into())[0].size(), size);
        }
    }

    #[test]
    fn a_console_with_its_own_lettering_has_it_in_its_shape() {
        for n in 2..=5 {
            let name = format!("PlayStation {n}");
            let (file, by) = platforms::wide(&name).unwrap();
            for colour in [false, true] {
                assert!(crate::icons::platform(file, colour).is_some(), "{file}");
            }
            let path = format!("../../assets/brand/platforms/{file}-color.svg");
            let drawing = std::fs::read_to_string(path).unwrap();
            let width = drawing.split("viewBox=\"0 0 ").nth(1).unwrap();
            let width: f32 = width.split(' ').next().unwrap().parse().unwrap();
            assert!((width / 24. - by).abs() < 0.001, "{file}: {width}");
            let boxes = layout_boxes(platform_logo::<()>(&name, 20., true).unwrap());
            assert_eq!(boxes[0].size(), Size::new(20. * by, 20.));
        }
        assert!(platforms::wide("PlayStation").is_none());
    }

    #[test]
    fn a_chip_is_as_wide_as_it_says() {
        for (name, platform) in [
            ("Name", None),
            ("Game Boy", Some("Game Boy")),
            ("Amiga", Some("Amiga")),
        ] {
            let boxes = layout_boxes(chip(name.into(), platform, false, false, tokens::DARK, ()));
            assert_eq!(boxes[0].width, chip_width(name, platform), "{name}");
        }
    }
}
