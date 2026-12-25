//! Page titles: `ui/PageHeader.svelte` and `ui/SectionHeader.svelte`. (`ui/PageSection.svelte`
//! renders a page description through rows and cards; it comes with the settings group.)
use crate::focus::Rect;
use crate::tokens::{self, Palette};
use iced::widget::{Space, column, container, row, text};
use iced::{Element, Length};

/// The top of a page, for `kept`.
const TOP: &str = "page:top";

/// How wide a page's parts are in a window this wide.
pub fn width(window: f32) -> f32 {
    window - 2. * tokens::gutter(window)
}

/// A page's parts under its head, between the same two gutters on every page. The caller
/// makes it scroll.
pub fn body<'a, M: 'a>(
    head: Element<'a, M>,
    parts: Vec<Element<'a, M>>,
    spacing: f32,
    window: f32,
) -> Element<'a, M> {
    let head = container(head)
        .id(TOP)
        .width(Length::Fill)
        .padding(iced::Padding::ZERO.top(tokens::SPACE_8));
    let gutter = tokens::gutter(window);
    let padding = iced::Padding::from([0., gutter]).bottom(tokens::SPACE_10);
    column![head, column(parts).spacing(spacing)]
        .padding(padding)
        .into()
}

/// What a page keeps in sight (`motion::follow`): the focused control, or the whole top of the
/// page while focus is in the first row of its `controls` and that row fits under it.
pub fn kept<'a>(
    controls: impl Iterator<Item = (&'a str, Rect)> + Clone,
    focused: Option<&str>,
    window: iced::Size,
) -> Option<String> {
    let (key, at) = controls.clone().find(|(key, _)| Some(*key) == focused)?;
    let first = controls.map(|(_, rect)| rect.top).reduce(f32::min)?;
    let fits = at.top + at.height + tokens::SPACE_2 <= window.height - tokens::FOOTER_HEIGHT;
    Some(if at.top == first && fits { TOP } else { key }.to_owned())
}

/// A page's title at the place the Library has its own, and at the end of the line what sits
/// beside it (a status line, actions). The parts begin right under it.
pub fn header<'a, M: 'a>(title: String, beside: Element<'a, M>) -> Element<'a, M> {
    let font = super::heading_font(&title, tokens::PAGE_FONT);
    let line = row![crate::accessibility::mark(
        text(super::words(title))
            .size(tokens::TYPE_28)
            .font(font)
            .shaping(iced::widget::text::Shaping::Advanced)
            .line_height(iced::widget::text::LineHeight::Relative(
                tokens::TITLE_HEIGHT
            ))
            .into(),
        || crate::accessibility::Spec::heading(1)
    )]
    .push(Space::new().width(Length::Fill))
    .push(beside);
    line.spacing(tokens::SPACE_3)
        .height(tokens::HEADER_HEIGHT - tokens::SPACE_8)
        .align_y(iced::Alignment::Center)
        .into()
}

/// A section title, an optional count and actions at the end of the line.
pub fn section_header<'a, M: 'a>(
    title: String,
    count: Option<usize>,
    actions: Option<Element<'a, M>>,
    palette: Palette,
) -> Element<'a, M> {
    let font = super::heading_font(&title, tokens::SECTION_FONT);
    let mut heading = row![crate::accessibility::mark(
        text(super::words(title))
            .size(tokens::TYPE_16)
            .font(font)
            .shaping(text::Shaping::Advanced)
            .line_height(iced::Pixels(tokens::SECTION_HEIGHT))
            .color(palette.fg)
            .into(),
        || crate::accessibility::Spec::heading(2)
    )]
    .spacing(tokens::SPACE_2)
    .align_y(iced::Alignment::Center);
    if let Some(count) = count {
        heading = heading.push(super::badge::badge(
            count,
            super::badge::Count::Section,
            palette,
        ));
    }
    container(
        row![
            heading,
            Space::new().width(Length::Fill).height(tokens::SPACE_8)
        ]
        .push(actions.unwrap_or_else(|| Space::new().into()))
        .spacing(tokens::SPACE_3)
        .align_y(iced::Alignment::Center),
    )
    .into()
}

/// A page description after the caller resolves visibility, locks, and job ids.
/// Decorative progress and card slots never compete for initial focus.
pub enum Item<'a, M> {
    Action(String, Element<'a, M>),
    Value(String, Element<'a, M>),
    Progress(Option<Element<'a, M>>),
    Cards(Element<'a, M>),
}

pub fn section<'a, M: 'a>(
    title: String,
    items: Vec<Item<'a, M>>,
    buttons: bool,
    p: Palette,
) -> (Option<String>, Element<'a, M>) {
    let mut initial = None;
    let rows = items
        .into_iter()
        .filter_map(|item| match item {
            Item::Action(..) if !buttons => None,
            Item::Action(key, row) | Item::Value(key, row) => {
                initial.get_or_insert(key);
                Some(row)
            }
            Item::Progress(row) => row,
            Item::Cards(cards) => Some(cards),
        })
        .collect();
    (initial, super::row::group(title, rows, p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::layout_boxes;
    use crate::tokens::DARK;

    #[test]
    fn section_opens_on_the_first_visible_control() {
        let blank = || -> Element<'static, ()> { Space::new().into() };
        for (buttons, want) in [(true, "act"), (false, "value")] {
            let (key, _) = section(
                "Video".into(),
                vec![
                    Item::Progress(None),
                    Item::Cards(blank()),
                    Item::Action("act".into(), blank()),
                    Item::Value("value".into(), blank()),
                ],
                buttons,
                DARK,
            );
            assert_eq!(key.as_deref(), Some(want));
        }
    }

    #[test]
    fn the_first_row_brings_the_top_of_its_page_along() {
        let window = iced::Size::new(800., 560.);
        let page = |tops: &[f32]| {
            let keys = ["a", "b", "c"].into_iter().zip(tops.to_vec());
            keys.map(|(key, top)| (key, Rect::new(0., top, 100., 44.)))
                .collect::<Vec<_>>()
        };
        let rows = page(&[300., 300., 400.]);
        let kept = |rows: &[(&str, Rect)], key| super::kept(rows.iter().copied(), key, window);
        assert_eq!(kept(&rows, Some("b")).as_deref(), Some(TOP));
        assert_eq!(kept(&rows, Some("c")).as_deref(), Some("c"));
        assert_eq!(kept(&rows, Some("nav:Library")), None);
        let low = page(&[480., 600.]);
        assert_eq!(
            kept(&low, Some("a")).as_deref(),
            Some("a"),
            "it comes first"
        );
    }

    #[test]
    fn a_section_header_keeps_its_height_with_or_without_a_count() {
        let plain: Element<'static, ()> = section_header("Paired".into(), None, None, DARK);
        let counted: Element<'static, ()> = section_header("Paired".into(), Some(3), None, DARK);
        let clear = Space::new().height(tokens::BUTTON_HEIGHT);
        let with_action: Element<'static, ()> =
            section_header("Finished".into(), Some(2), Some(clear.into()), DARK);
        assert_eq!(layout_boxes(with_action)[0].height, tokens::BUTTON_HEIGHT);
        assert_eq!(layout_boxes(plain)[0].height, tokens::SPACE_8);
        assert_eq!(layout_boxes(counted)[0].height, tokens::SPACE_8);
    }
}
