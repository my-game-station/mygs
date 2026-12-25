//! `ui/Tile.svelte`: a game tile, its cover with the tags the Library puts on it, the name,
//! the caption and a note. Focus is grow, glow and tint; the mouse gets the tile's actions as
//! hover icons, which keep their space when hidden.
use super::cover::{self, Art};
use super::motion::depth::{self, Slot};
use crate::input;
use crate::tokens::{self, Palette};
use iced::widget::{Space, button, column, container, mouse_area, row, stack, text};
use iced::{Background, Border, Element, Length};

/// What one tile shows.
pub struct TileView<'a> {
    pub key: Option<u64>,
    pub name: String,
    pub subtitle: String,
    /// "Recently played", or empty.
    pub note: String,
    pub art: Option<&'a Art>,
    pub flight_art: Option<&'a Art>,
    pub width: f32,
    /// The game that the page opens: its cover flies there.
    pub selected: bool,
    /// Glows: focused for the keyboard or the pad, or under the pointer.
    pub lit: bool,
    pub focused: bool,
    /// Not installed and not downloading: the cover is dimmed.
    pub dimmed: bool,
    /// Not playable (not installed, or its host is offline): `art` is the grey cover.
    pub grey: bool,
    pub favorite: bool,
    pub hidden: bool,
    pub offline: bool,
    /// A recomp that waits for its setup: grey, with a spanner.
    pub setup: bool,
    pub playing: bool,
    /// Source logos and the `+N` of variants not shown (`titleMarker`, `coverMarks`).
    pub sources: Vec<&'static str>,
    pub more: usize,
    /// How many hosts have the game, at the right, only when several do.
    pub host: Option<String>,
    /// The words of the Hidden, Offline and Playing tags.
    pub words: TileWords,
    /// A job on the game: the download clock or the busy shade.
    pub progress: Option<TileProgress>,
}

/// A job on a tile's cover (`.cover.clock`, `.cover.busy`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileProgress {
    /// 0 to 1, swept clockwise from 12 o'clock on a downloading game.
    pub fraction: f32,
    /// Not installed and downloading: the cover is grey outside the sweep.
    pub clock: bool,
    /// Paused or failed: the swept colour is darker.
    pub held: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TileWords {
    pub hidden: String,
    pub offline: String,
    pub playing: String,
}

/// The tile's messages: pressed, the pointer entering and leaving, and the hover actions.
pub struct TileEvents<M> {
    pub press: M,
    pub enter: M,
    pub exit: M,
    pub actions: Vec<(&'static str, M)>,
    pub show_actions: bool,
}

pub fn tile<'a, M: Clone + 'static>(
    view: TileView<'a>,
    palette: Palette,
    events: TileEvents<M>,
) -> Element<'a, M> {
    let press = Some(events.press);
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            value: (!view.subtitle.is_empty()).then(|| view.subtitle.clone()),
            ..crate::accessibility::Spec::button(&view.name, true)
        },
        &press,
    );
    let lit = view.lit;
    let corner = tokens::art_corner(view.width, view.width / tokens::TILE_ASPECT);
    let mut picture = cover::cover::<M>(view.art, &view.name, view.width, palette);
    // The grey art comes from the caller; the shade is the CSS brightness and contrast on top.
    // A download's clock darkens the cover itself (`.cover.clock`): no second shade.
    let veil_ink = if view.progress.is_some_and(|p| p.clock) {
        None
    } else if view.dimmed {
        Some(tokens::COVER_DIM_SHADE)
    } else if view.grey {
        Some(tokens::COVER_OFFLINE_SHADE)
    } else {
        None
    };
    if let Some(ink) = veil_ink {
        let veil = container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(ink)),
                border: Border {
                    radius: corner.into(),
                    ..Default::default()
                },
                ..Default::default()
            });
        picture = stack![picture, veil].into();
    }
    if let Some(progress) = view.progress {
        if progress.clock
            && let Some(Art::Image(handle) | Art::Icon(handle)) = view.art
        {
            picture = super::sweep::sweep(
                picture,
                handle.clone(),
                progress.fraction,
                progress.held,
                matches!(view.art, Some(Art::Icon(_))),
            );
        }
        picture = stack![picture, shade(progress.clock, view.width)].into();
    }
    let on_cover = tokens::DARK;
    let mut top = row![].spacing(tokens::SPACE_1);
    if view.playing {
        top = top.push(cover::tag(
            Some("play"),
            Some(view.words.playing.clone()),
            on_cover.ok,
        ));
    }
    if view.offline {
        top = top.push(cover::tag(
            Some("wifi-off"),
            Some(view.words.offline.clone()),
            on_cover.fg,
        ));
    }
    if view.setup {
        top = top.push(cover::tag(Some("wrench"), None, on_cover.fg));
    }
    if view.hidden {
        top = top.push(cover::tag(Some("eye-off"), None, on_cover.fg));
    }
    let heart: Element<'a, M> = if view.favorite {
        let solid = |ink| super::glyph(crate::icons::favorite(), tokens::CARD_HEART, ink);
        // iced svg has no filter: an offset dark copy stands in for the drop shadow.
        // Centred on the tags' line (`top: calc(10px + (var(--pill) - 18px) / 2)`).
        container(stack![
            container(solid(tokens::CARD_HEART_SHADOW)).padding(iced::Padding {
                top: tokens::LINE,
                ..Default::default()
            }),
            solid(on_cover.favorite),
        ])
        .center_y(tokens::TYPE_28)
        .into()
    } else {
        Space::new().into()
    };
    let mut bottom = row![cover::source_tag(&view.sources, view.width, view.more)]
        .spacing(tokens::SPACE_1)
        .align_y(iced::Alignment::Center);
    if let Some(host) = view.host {
        bottom = bottom
            .push(Space::new().width(Length::Fill))
            .push(cover::tag(None, Some(host), on_cover.fg));
    }
    let tags = column![
        row![top, Space::new().width(Length::Fill), heart],
        Space::new().height(Length::Fill),
        bottom,
    ]
    .padding(tokens::UTILITY_GAP)
    .width(view.width)
    .height(view.width * tokens::TILE_COVER_HEIGHT / tokens::TILE_WIDTH);
    let selected = view.flight_art.filter(|_| view.selected);
    let tags: Element<'a, M> = if selected.is_some() {
        depth::mark(Slot::Decorations, tags)
    } else {
        tags.into()
    };
    let face: Element<'a, M> = if view.playing {
        let ring = super::motion::layer(
            Space::new().width(Length::Fill).height(Length::Fill),
            super::motion::Effect::Recording(on_cover.ok, corner),
        );
        stack![picture, ring, tags].into()
    } else {
        stack![picture, tags].into()
    };
    let face = if let (Some(art), Some(key)) = (selected, view.key) {
        depth::mark(
            Slot::Frame {
                key,
                art,
                focused: view.focused,
                dim: view.grey,
            },
            face,
        )
    } else {
        face
    };
    let framed = super::motion::animate(
        face,
        super::motion::Effect::Tile,
        lit,
        false,
        iced::Color::TRANSPARENT,
    );
    // Tile.svelte dims the cover artwork independently of the caption.
    let name_ink = palette.fg;
    let subtitle = !view.subtitle.is_empty();
    let caption = input::hover_actions(
        text(view.subtitle)
            .size(tokens::TYPE_12)
            .color(palette.muted)
            .width(Length::Fill),
        events.actions,
        events.show_actions,
        palette.fg,
    );
    let name = super::words(view.name);
    let side = super::start(&name);
    let card = column![
        framed,
        container(super::motion::baseline(
            text(name)
                .size(tokens::TYPE_14)
                .font(tokens::CAPTION_FONT)
                .align_x(side)
                .shaping(iced::widget::text::Shaping::Advanced)
                .line_height(iced::Pixels(tokens::FIELD_LINE))
                .color(name_ink),
            tokens::LINE
        ))
        .padding([0., tokens::SEGMENT_GAP]),
    ]
    .extend((!view.note.is_empty()).then(|| {
        text(view.note)
            .size(tokens::TYPE_11)
            .color(palette.muted)
            .into()
    }))
    .spacing(tokens::SPACE_3)
    .width(view.width);
    let card: Element<'a, M> = if subtitle {
        card.push(caption).into()
    } else {
        // Keep pointer actions out of the caption and out of the grid's layout.
        stack![
            card,
            container(caption).width(view.width).align_right(view.width)
        ]
        .into()
    };
    let card = super::motion::animate::<M>(
        card,
        super::motion::Effect::GridFocus,
        view.focused,
        false,
        iced::Color::TRANSPARENT,
    );
    mouse_area(crate::accessibility::control(
        button(card)
            .padding(0)
            .on_press_maybe(press)
            .style(|_, _| button::Style::default())
            .into(),
        semantic,
    ))
    .on_enter(events.enter)
    .on_exit(events.exit)
    .into()
}

/// How high `name` is under a cover this wide: it wraps, so a row is as high as its longest
/// name. Kept, because every step down a long Library asks for all the rows above.
pub fn name_height(name: &str, width: f32) -> f32 {
    use std::{cell::RefCell, collections::HashMap};
    thread_local! {
        static KNOWN: RefCell<(f32, HashMap<String, f32>)> = RefCell::default();
    }
    KNOWN.with_borrow_mut(|(at, known)| {
        if *at != width {
            (*at, *known) = (width, HashMap::new());
        }
        if let Some(height) = known.get(name) {
            return *height;
        }
        let line = tokens::FIELD_LINE / tokens::TYPE_14;
        let room = width - 2. * tokens::SEGMENT_GAP;
        let words = super::measure(name, tokens::CAPTION_FONT, tokens::TYPE_14, line, room);
        known.insert(name.to_owned(), words.height);
        words.height
    })
}

/// `.cover.clock::after` darkens the bottom under the percent; `.cover.busy::after` the
/// whole cover a little, so the status in the centre reads.
fn shade<'a, M: 'a>(clock: bool, width: f32) -> Element<'a, M> {
    let fill = if clock {
        iced::gradient::Linear::new(iced::Degrees(180.))
            .add_stop(0.6, iced::Color::TRANSPARENT)
            .add_stop(1., tokens::CLOCK_SHADE)
    } else {
        let [top, middle, bottom] = tokens::BUSY_SHADE;
        iced::gradient::Linear::new(iced::Degrees(180.))
            .add_stop(0., top)
            .add_stop(0.4, middle)
            .add_stop(1., bottom)
    };
    container(Space::new())
        .width(width)
        .height(width * tokens::TILE_COVER_HEIGHT / tokens::TILE_WIDTH)
        .style(move |_| container::Style {
            background: Some(fill.into()),
            border: Border {
                radius: tokens::art_corner(width, width / tokens::TILE_ASPECT).into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::layout_boxes;
    use crate::tokens::DARK;

    fn view(lit: bool) -> TileView<'static> {
        TileView {
            key: None,
            name: "Portal 2".into(),
            subtitle: "Steam".into(),
            note: String::new(),
            art: None,
            flight_art: None,
            width: tokens::TILE_WIDTH,
            selected: lit,
            lit,
            focused: lit,
            dimmed: false,
            grey: false,
            favorite: lit,
            hidden: false,
            offline: false,
            setup: false,
            playing: false,
            sources: vec!["steam"],
            more: 0,
            host: None,
            words: TileWords::default(),
            progress: None,
        }
    }

    /// The recording ring's strength on each frame drawn `after` the first redraw.
    fn ring(playing: bool, reduced: bool, after: std::time::Duration) -> Vec<f64> {
        watch(playing, reduced, after, None, None).0
    }

    /// The ring's strengths after an optional window `event` and two redraws seen
    /// through `viewport` (the window when `None`), and whether the last redraw asked
    /// for another frame.
    fn watch(
        playing: bool,
        reduced: bool,
        after: std::time::Duration,
        event: Option<iced::window::Event>,
        viewport: Option<iced::Rectangle>,
    ) -> (Vec<f64>, bool) {
        use iced::advanced::{Layout, layout, renderer::Headless, widget::Tree};
        crate::ui::motion::reduced(reduced);
        let view = TileView {
            playing,
            ..view(false)
        };
        let mut element = tile(
            view,
            DARK,
            TileEvents {
                press: (),
                enter: (),
                exit: (),
                actions: vec![],
                show_actions: false,
            },
        );
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            tokens::FONT,
            iced::Pixels(tokens::TYPE_16),
            Some("tiny-skia"),
        ))
        .unwrap();
        let mut tree = Tree::new(&element);
        let size = crate::window::SIZE;
        let node = element.as_widget_mut().layout(
            &mut tree,
            &renderer,
            &layout::Limits::new(iced::Size::ZERO, size),
        );
        let viewport = viewport.unwrap_or(iced::Rectangle::with_size(size));
        let start = iced::time::Instant::now();
        let mut again = false;
        let events = event.into_iter().map(iced::Event::Window).chain(
            [start, start + after]
                .map(|time| iced::Event::Window(iced::window::Event::RedrawRequested(time))),
        );
        for event in events {
            let mut messages = vec![];
            let mut shell = iced::advanced::Shell::new(&mut messages);
            element.as_widget_mut().update(
                &mut tree,
                &event,
                Layout::new(&node),
                iced::mouse::Cursor::Unavailable,
                &renderer,
                &mut iced::advanced::clipboard::Null,
                &mut shell,
                &viewport,
            );
            again = shell.redraw_request() != iced::window::RedrawRequest::Wait;
        }
        let samples = crate::test_support::recorded(|| {
            element.as_widget().draw(
                &tree,
                &mut renderer,
                &iced::Theme::Dark,
                &Default::default(),
                Layout::new(&node),
                iced::mouse::Cursor::Unavailable,
                &viewport,
            )
        });
        crate::ui::motion::reduced(false);
        let strengths = samples
            .iter()
            .filter(|s| s["role"] == "recording")
            .map(|s| s["opacity"].as_f64().unwrap())
            .collect();
        (strengths, again)
    }

    #[test]
    fn the_ring_holds_still_and_full_while_the_window_is_unfocused_or_the_tile_is_off_screen() {
        let half = tokens::MOTION_DRILL * 5 / 2;
        let seen = watch(true, false, half, None, None);
        assert!(seen.1, "a visible ring keeps breathing");
        let unfocused = Some(iced::window::Event::Unfocused);
        assert_eq!(watch(true, false, half, unfocused, None), (vec![1.], false));
        let below = iced::Rectangle::new(
            iced::Point::new(0., crate::window::SIZE.height * 2.),
            crate::window::SIZE,
        );
        assert!(
            !watch(true, false, half, None, Some(below)).1,
            "off screen asks for no frames"
        );
        let focused = Some(iced::window::Event::Focused);
        assert!(
            watch(true, false, half, focused, None).1,
            "focus resumes it"
        );
    }

    #[test]
    fn a_playing_cover_breathes_a_recording_ring_that_stays_lit_under_reduced_motion() {
        let half = tokens::MOTION_DRILL * 5 / 2;
        assert!(
            ring(false, false, half).is_empty(),
            "no ring when not playing"
        );
        assert_eq!(ring(true, false, std::time::Duration::ZERO), vec![1.]);
        let dim = ring(true, false, half);
        assert_eq!(dim.len(), 1);
        assert!(
            (dim[0] - f64::from(tokens::PLAYING_DIM)).abs() < 0.01,
            "{dim:?}"
        );
        assert_eq!(ring(true, true, half), vec![1.], "still and full");
    }

    #[test]
    fn the_playing_ring_keeps_the_tile_size() {
        let events = || TileEvents {
            press: (),
            enter: (),
            exit: (),
            actions: vec![],
            show_actions: false,
        };
        let playing = TileView {
            playing: true,
            ..view(false)
        };
        assert_eq!(
            layout_boxes(tile(playing, DARK, events()))[0],
            layout_boxes(tile(view(false), DARK, events()))[0]
        );
    }

    #[test]
    fn a_name_that_wraps_is_as_high_as_its_row_counts_with() {
        for name in [
            "Portal",
            "The Extraordinarily Long Voyage of Captain Marigold",
        ] {
            let events = TileEvents {
                press: (),
                enter: (),
                exit: (),
                actions: vec![],
                show_actions: false,
            };
            let view = TileView {
                name: name.into(),
                subtitle: String::new(),
                ..view(false)
            };
            let cover = tokens::TILE_WIDTH / tokens::TILE_ASPECT + tokens::SPACE_3;
            let height = layout_boxes(tile(view, DARK, events))[0].height;
            let counted = cover + name_height(name, tokens::TILE_WIDTH);
            assert!(
                (height - counted).abs() < 0.5,
                "{name}: {height}, {counted}"
            );
        }
    }

    #[test]
    fn hover_actions_and_focus_never_change_the_tile_size() {
        let events = |shown| TileEvents {
            press: (),
            enter: (),
            exit: (),
            actions: vec![("heart", ()), ("eye-off", ())],
            show_actions: shown,
        };
        let mouse = layout_boxes(tile(view(false), DARK, events(true)));
        let pad = layout_boxes(tile(view(true), DARK, events(false)));
        assert_eq!(mouse[0], pad[0]);
        assert_eq!(mouse[0].width, tokens::TILE_WIDTH);
        let art = Art::Image(iced::widget::image::Handle::from_rgba(2, 3, vec![255; 24]));
        let mut clock = view(false);
        clock.art = Some(&art);
        clock.progress = Some(TileProgress {
            fraction: 0.25,
            clock: true,
            held: false,
        });
        let downloading = layout_boxes(tile(clock, DARK, events(false)));
        assert_eq!(
            downloading[0], pad[0],
            "the clock and its shade keep the tile's size"
        );
    }

    #[test]
    fn a_favourite_shows_the_card_heart_and_a_grey_cover_gets_its_shade() {
        let events = || TileEvents {
            press: (),
            enter: (),
            exit: (),
            actions: vec![],
            show_actions: false,
        };
        let heart =
            |b: &&iced::Rectangle| b.width == tokens::CARD_HEART && b.height == tokens::CARD_HEART;
        let favourite = layout_boxes(tile(view(true), DARK, events()));
        assert_eq!(favourite.iter().filter(heart).count(), 2);
        let plain = layout_boxes(tile(view(false), DARK, events()));
        assert_eq!(plain.iter().filter(heart).count(), 0);
        let cover = |boxes: &[iced::Rectangle]| {
            let height = tokens::TILE_WIDTH / 0.70;
            boxes
                .iter()
                .filter(|b| b.width == tokens::TILE_WIDTH && b.height == height)
                .count()
        };
        let grey = TileView {
            grey: true,
            ..view(false)
        };
        assert_eq!(
            cover(&layout_boxes(tile(grey, DARK, events()))),
            cover(&plain) + 2
        );
    }
}
