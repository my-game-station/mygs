//! The one row of the app: a name, a tag (Changed for this game) with its way back, a second
//! line where a thing has two facts, and one end. It draws its own ground, focus and hover;
//! `parts.rs` places the parts.
use crate::accessibility::{self as a11y, Actions, Spec};
use crate::tokens::{self, Palette};
use iced::widget::{Space, button, column, container, text};
use iced::{Background, Border, Element, Length};

mod parts;

/// A row narrower than this has its value under its name when both do not fit on one line.
pub const NARROW: f32 = 400.;

/// Whether a row of `width` has its end under its name. `needs` is the width that shows both
/// whole, none when the end stays beside the name in any case.
pub fn folds(width: f32, needs: impl FnOnce() -> Option<f32>) -> bool {
    width < NARROW && needs().is_some_and(|needs| needs > width)
}

/// What a row needs for its name and an `end` so wide beside it.
pub fn needs(name: &str, end: f32) -> f32 {
    2. * PAD + wide(name, tokens::face(650)) + tokens::SPACE_2 + end
}

/// How wide a name or a value is when nothing of it is cut.
pub fn wide(words: &str, font: iced::Font) -> f32 {
    let (size, line) = (tokens::TYPE_14, tokens::FIELD_LINE / tokens::TYPE_14);
    super::measure(&super::words(words), font, size, line, f32::INFINITY).width
}

/// From the edge to the name, and from the end to the other edge.
const PAD: f32 = tokens::SPACE_5 + tokens::LINE;

/// How high a row is, for the focus boxes of a page: `folds` with its end under its name,
/// `noted` with a second line.
pub fn height(folds: bool, noted: bool) -> f32 {
    match (folds, noted) {
        // Two lines have room in it.
        (false, _) => tokens::ROW_HEIGHT,
        (true, false) => tokens::ROW_FOLDED,
        (true, true) => tokens::ROW_FOLDED + tokens::SPACE_5,
    }
}

/// One line that ends with "…" where its room ends.
pub fn ellipsis<'a, M: 'a>(
    words: String,
    size: f32,
    font: iced::Font,
    ink: iced::Color,
) -> Element<'a, M> {
    let height = if size > tokens::TYPE_12 {
        tokens::FIELD_LINE
    } else {
        tokens::TYPE_16
    };
    super::line::Line {
        size,
        height,
        font,
        ink: Some(ink),
        ..super::line::Line::new(words)
    }
    .into()
}

/// `ellipsis` in a column of its own, as wide as there is room.
pub fn clipped<'a, M: 'a>(
    words: String,
    size: f32,
    font: iced::Font,
    ink: iced::Color,
) -> Element<'a, M> {
    container(ellipsis(words, size, font, ink))
        .width(Length::Fill)
        .into()
}

/// What stands at a row's end.
pub struct End<'a, M> {
    /// A value in words, or a control.
    value: String,
    control: Option<Element<'a, M>>,
    /// An arrow at the end line: a press leads on.
    opens: bool,
    /// May go under the name in a narrow row. A switch and an arrow stay beside it.
    folds: bool,
    /// What is empty beside its ink, so that all ends end on one line.
    blank: f32,
}
impl<'a, M: 'a> End<'a, M> {
    /// Also of a row that does something at once, without a word.
    pub fn value(value: impl Into<String>) -> Self {
        let value = value.into();
        Self {
            folds: !value.is_empty(),
            value,
            control: None,
            opens: false,
            blank: 0.,
        }
    }
    /// Of a row that leads on: the arrow, after the value if there is one.
    pub fn opens(value: impl Into<String>) -> Self {
        Self {
            opens: true,
            blank: tokens::ARROW_BLANK,
            ..Self::value(value)
        }
    }
    /// A switch, or another thing that stays beside the name.
    pub fn fixed(control: impl Into<Element<'a, M>>) -> Self {
        Self {
            control: Some(control.into()),
            ..Self::value("")
        }
    }
    /// A box or buttons.
    pub fn wide(control: impl Into<Element<'a, M>>) -> Self {
        Self {
            folds: true,
            ..Self::fixed(control)
        }
    }
    /// A value between two arrows, whose grounds go over the end line.
    pub fn stepper(control: impl Into<Element<'a, M>>) -> Self {
        Self {
            blank: tokens::STEP_BLANK,
            ..Self::wide(control)
        }
    }
    fn draw(value: String, opens: bool, p: Palette, ink: iced::Color) -> Element<'a, M> {
        let bare = value.is_empty();
        let words = ellipsis(value, tokens::TYPE_14, tokens::FONT_SEMIBOLD, ink);
        let arrow = || super::icon("chevron-right", tokens::TYPE_16, p.muted);
        match (bare, opens) {
            (true, false) => Space::new().into(),
            (true, true) => arrow().into(),
            (false, false) => words,
            // Over the value's padding: a long value is cut, the arrow is not.
            (false, true) => iced::widget::stack![
                container(words)
                    .width(Length::Shrink)
                    .padding(iced::Padding::ZERO.right(tokens::TYPE_16 + tokens::SPACE_1)),
                container(arrow())
                    .align_right(Length::Fill)
                    .center_y(Length::Fill)
            ]
            .into(),
        }
    }
}

/// A pill after a row's name.
pub fn tag<'a, M: 'a>(words: &str, p: Palette) -> Element<'a, M> {
    container(super::line::Line {
        size: tokens::TYPE_11,
        height: tokens::CHROME_ICON,
        font: tokens::FONT_BOLD,
        ink: Some(p.tag),
        ..super::line::Line::new(words)
    })
    .width(Length::Shrink)
    .padding([tokens::LINE, tokens::SPACE_2])
    .style(move |_| container::Style {
        background: Some(p.accent.scale_alpha(0.14).into()),
        border: Border::default().rounded(tokens::RADIUS_ROUND),
        ..Default::default()
    })
    .into()
}

/// The way back to the default in a changed row, always in sight.
pub fn reset<'a, M: Clone + 'static>(lit: bool, p: Palette, press: M) -> Element<'a, M> {
    super::button::icon("rotate-ccw", false, lit, p, press)
}

pub struct Row<'a, M> {
    /// Before the name: a picture and how high it makes the row, as an account has one, or a
    /// mark that makes it no higher.
    pub lead: Option<(Element<'a, M>, f32)>,
    pub label: String,
    pub tag: Option<Element<'a, M>>,
    pub reset: Option<Element<'a, M>>,
    pub note: Option<Element<'a, M>>,
    pub end: End<'a, M>,
    pub lit: bool,
    /// It takes no press for the moment only, and looks as it did.
    pub busy: bool,
}

impl<'a, M: Clone + 'static> Row<'a, M> {
    pub fn new(label: impl Into<String>, end: End<'a, M>, lit: bool) -> Self {
        Self {
            lead: None,
            label: label.into(),
            tag: None,
            reset: None,
            note: None,
            end,
            lit,
            busy: false,
        }
    }
    /// The parts in their places, without the ground.
    pub fn parts(self, p: Palette, name: iced::Color, value: iced::Color) -> Element<'a, M> {
        let (size, font) = match self.lead {
            Some((_, tall)) if tall > 0. => (tokens::TYPE_16, tokens::FONT_BOLD),
            _ => (tokens::TYPE_14, tokens::face(650)),
        };
        let (lead, tall) = self
            .lead
            .map_or((None, 0.), |(lead, tall)| (Some(lead), tall));
        let end = self.end;
        let control = end.control;
        let control = control.unwrap_or_else(|| End::draw(end.value, end.opens, p, value));
        let or_nothing = |part: Option<Element<'a, M>>| part.unwrap_or_else(|| Space::new().into());
        Element::new(parts::Parts {
            noted: self.note.is_some(),
            parts: [
                or_nothing(lead),
                ellipsis(self.label, size, font, name),
                or_nothing(self.tag),
                or_nothing(self.reset),
                or_nothing(self.note),
                control,
            ],
            folds: end.folds,
            blank: end.blank,
            tall,
        })
    }
    pub fn view(self, p: Palette, press: Option<M>) -> Element<'a, M> {
        let semantic = a11y::press(
            || Spec {
                value: (!self.end.value.is_empty()).then(|| self.end.value.clone()),
                ..Spec::button(&self.label, press.is_some())
            },
            &press,
        );
        self.said(p, press, semantic)
    }
    /// `view` for a control that is more than a button to a screen reader.
    pub fn said(
        mut self,
        p: Palette,
        press: Option<M>,
        semantic: Option<(Spec, Actions<M>)>,
    ) -> Element<'a, M> {
        let lit = self.lit;
        // What cannot be pressed does not look as if it could.
        let fixed = press.is_none() && !self.busy;
        let ink = if fixed { p.muted } else { p.fg };
        if fixed && self.end.opens {
            (self.end.opens, self.end.blank) = (false, 0.);
        }
        let row = row_button(self.parts(p, ink, ink), lit, fixed, p, press);
        a11y::control(row, semantic)
    }
}

/// A row's second line.
pub fn note<'a, M: 'a>(words: String, ink: iced::Color) -> Element<'a, M> {
    ellipsis(words, tokens::TYPE_12, tokens::FONT, ink)
}

/// The second line of a row whose change failed.
pub fn failed<'a, M: 'a>(error: &str, p: Palette) -> Option<Element<'a, M>> {
    let words = || error.to_owned();
    (!error.is_empty()).then(|| a11y::alert(note(words(), p.danger), words))
}

/// A row that opens and closes what it names: the chevron points down while it is open.
/// `warning` puts the warning sign of the questions before it; it is what a screen reader says.
pub fn disclosure<'a, M: Clone + 'static>(
    label: String,
    warning: Option<String>,
    open: bool,
    lit: bool,
    palette: Palette,
    on_press: Option<M>,
) -> Element<'a, M> {
    let warns = warning.is_some();
    let semantic = a11y::press(
        || Spec {
            expanded: Some(open),
            ..Spec::button(
                warning.map_or_else(|| label.clone(), |w| format!("{w}: {label}")),
                on_press.is_some(),
            )
        },
        &on_press,
    );
    let mut end = End::opens("");
    if open {
        end.control = Some(super::icon("chevron-down", tokens::TYPE_16, palette.muted).into());
    }
    if on_press.is_none() {
        end = End::value("");
    }
    let mark = super::icon("alert-circle", tokens::ICON, palette.warn);
    let row = Row {
        lead: warns.then(|| (mark.into(), 0.)),
        ..Row::new(label, end, lit)
    };
    // It is there to be read, also when it has nothing to open.
    let row = row_button(
        row.parts(palette, palette.fg, palette.fg),
        lit,
        false,
        palette,
        on_press,
    );
    a11y::control(row, semantic)
}

/// What a row's ground says. Focus is the tint that `Effect::Row` lays over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    Rest,
    /// Under the pointer.
    Hover,
    /// Focus, for a row that is no `Effect::Row`.
    Lit,
    /// It can only be read.
    Fixed,
}

impl Ground {
    pub fn focus(lit: bool) -> Self {
        if lit { Self::Lit } else { Self::Rest }
    }
    /// Of a button that `Effect::Row` tints while it is `lit`.
    pub fn button(status: button::Status, lit: bool) -> Self {
        let over = matches!(status, button::Status::Hovered | button::Status::Pressed);
        if over && !lit {
            Self::Hover
        } else {
            Self::Rest
        }
    }
}

/// The one ground of every row, as MyGS Launcher has it: on a page a plain surface, on a panel or
/// in a window nothing, but for a row that cannot be changed. No row has a frame.
/// Call it while drawing: only then is it known where the row lies.
pub fn ground(is: Ground, p: Palette) -> (Option<Background>, Border) {
    let sheet = super::motion::on_sheet();
    let color = match is {
        Ground::Rest => (!sheet).then_some(p.surface),
        Ground::Hover => Some(tokens::mix(p.accent, p.surface, tokens::HOVER_TINT.a)),
        Ground::Lit => Some(tokens::mix(p.accent, p.surface, tokens::FOCUS_TINT.a)),
        Ground::Fixed => Some(if sheet { p.raised } else { p.surface }),
    };
    let border = Border::default().rounded(tokens::RADIUS_CONTROL);
    (color.map(Into::into), border)
}

/// `ground` for a row that is a container.
pub fn plain(is: Ground, p: Palette) -> container::Style {
    let (background, border) = ground(is, p);
    container::Style {
        background,
        border,
        ..Default::default()
    }
}

/// A row's ground and press area. `fixed` is a row that can only be read.
pub(crate) fn row_button<'a, M: Clone + 'static>(
    content: Element<'a, M>,
    lit: bool,
    fixed: bool,
    palette: Palette,
    on_press: Option<M>,
) -> Element<'a, M> {
    let enabled = on_press.is_some();
    super::motion::animate(
        button(content)
            .width(Length::Fill)
            .padding(0)
            .on_press_maybe(on_press)
            .style(move |_, status| {
                // Grey words cannot be read on the lighter ground under the tint of focus.
                let is = if fixed && !lit {
                    Ground::Fixed
                } else {
                    Ground::button(status, lit)
                };
                let (background, border) = ground(is, palette);
                button::Style {
                    background,
                    text_color: palette.fg,
                    border,
                    ..Default::default()
                }
            }),
        super::motion::Effect::Row,
        lit,
        enabled,
        iced::Color::TRANSPARENT,
    )
}

/// The switch's track and knob (`ui/Switch.svelte`), never focusable itself. `key` tells one
/// setting from the next, so that only a change of its own moves the knob.
pub fn track<'a, M: 'a>(key: &str, on: bool, palette: Palette) -> Element<'a, M> {
    let knob = container(Space::new())
        .width(tokens::SWITCH_KNOB)
        .height(tokens::SWITCH_KNOB)
        .style(move |_| container::Style {
            background: Some(palette.fg.into()),
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    let placed = super::motion::animate(
        knob,
        super::motion::Effect::Switch(super::motion::depth::identity(key)),
        on,
        false,
        iced::Color::TRANSPARENT,
    );
    container(placed)
        .width(tokens::SWITCH_WIDTH)
        .height(tokens::SWITCH_HEIGHT)
        .center_y(tokens::SWITCH_HEIGHT)
        .padding([0.0, tokens::SPACE_1])
        .style(move |_| container::Style {
            background: Some(if on { palette.accent } else { palette.line }.into()),
            border: Border::default().rounded(tokens::RADIUS_ROUND),
            ..Default::default()
        })
        .into()
}

/// `ui/Switch.svelte` as a row: the label, an error under it, the track at the end. A press
/// flips it.
pub fn switch_row<'a, M: Clone + 'static>(
    key: &str,
    label: String,
    on: bool,
    error: &str,
    lit: bool,
    palette: Palette,
    on_press: Option<M>,
) -> Element<'a, M> {
    let semantic = a11y::press(
        || Spec {
            role: accesskit::Role::Switch,
            checked: Some(on),
            ..Spec::button(&label, on_press.is_some())
        },
        &on_press,
    );
    let mut row = Row::new(label, End::fixed(track(key, on, palette)), lit);
    row.note = failed(error, palette);
    row.said(palette, on_press, semantic)
}

/// Group.svelte. The rows own their surfaces and inter-row spacing.
pub fn group<'a, M: 'a>(
    title: String,
    rows: Vec<Element<'a, M>>,
    palette: Palette,
) -> Element<'a, M> {
    let mut group = column![];
    if !title.is_empty() {
        group = group
            .push(
                text(title.clone())
                    .font(super::heading_font(&title, tokens::face(750)))
                    .size(tokens::TYPE_16)
                    .line_height(iced::Pixels(tokens::SECTION_HEIGHT))
                    .color(palette.fg),
            )
            .push(Space::new().height(tokens::SPACE_3));
    }
    group
        .push(column(rows).spacing(tokens::SPACE_2))
        .padding(iced::Padding {
            bottom: tokens::SPACE_6,
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::layout_boxes;
    use crate::tokens::DARK;

    fn at(width: f32, row: Element<'static, ()>) -> Vec<iced::Rectangle> {
        layout_boxes(container(row).width(width).into())
    }

    /// A page's row is a plain surface, a panel's has no ground, and neither has a frame. What
    /// can only be read, what the pointer is on and what has focus are told apart on both.
    #[test]
    fn a_row_has_a_ground_but_no_frame_on_a_page_and_none_on_a_panel() {
        use crate::test_support::Stage;
        use crate::ui::motion::{Effect, layer, reduced};
        use iced::mouse::Event::CursorEntered;
        reduced(false);
        let shot = |panel: bool, lit, press: Option<()>, touch: Option<iced::mouse::Event>| {
            let row = Row::new("", End::value(""), lit).view(DARK, press);
            let row = container(row).width(300.);
            let row = if panel {
                layer(row, Effect::Sheet)
            } else {
                row.into()
            };
            let page = container(row)
                .center(Length::Fill)
                .style(|_| container::background(DARK.bg))
                .into();
            let mut stage = Stage::new(iced::Size::new(400., 200.));
            stage.shot(page, 0., touch).0
        };
        let bytes = |c: iced::Color| c.into_rgba8();
        let middle = |picture: &image::RgbaImage| picture.get_pixel(200, 100).0;
        for (panel, rest, fixed) in [
            (false, DARK.surface, DARK.surface),
            (true, DARK.bg, DARK.raised),
        ] {
            let still = shot(panel, false, Some(()), None);
            assert_eq!(middle(&still), bytes(rest));
            // The hairline was its first line of pixels.
            assert_eq!(still.get_pixel(200, 71).0, bytes(rest), "no frame");
            assert_eq!(middle(&shot(panel, false, None, None)), bytes(fixed));
            let read_only = middle(&shot(panel, true, None, None));
            assert_eq!(read_only, middle(&shot(panel, true, Some(()), None)));
            let over = middle(&shot(panel, false, Some(()), Some(CursorEntered)));
            let focus = middle(&shot(panel, true, Some(()), None));
            assert!(focus[2] > over[2] + 20 && over[2] > middle(&still)[2] + 10);
        }
    }

    /// Its page works for a moment: the row takes no press, but looks as before.
    #[test]
    fn a_busy_row_does_not_look_as_if_it_could_only_be_read() {
        use crate::test_support::Stage;
        let shot = |busy, press: Option<()>| {
            let row = Row {
                busy,
                ..Row::new("Status", End::opens("Playing"), false)
            };
            let row = super::super::motion::layer(
                container(row.view(DARK, press)).width(300.),
                super::super::motion::Effect::Sheet,
            );
            let page = container(row).center(Length::Fill).into();
            Stage::new(iced::Size::new(400., 200.))
                .shot(page, 0., None)
                .0
        };
        assert!(shot(true, None) == shot(false, Some(())));
        assert!(shot(false, None) != shot(false, Some(())));
    }

    #[test]
    fn every_end_ends_on_one_line_whatever_the_name_is() {
        let long = "A name that goes on and on ".repeat(8);
        for name in ["Resolution", &long] {
            for tagged in [false, true] {
                let row = |end| {
                    let tag = tagged.then(|| tag("Changed for this game", DARK));
                    let reset = tagged.then(|| reset(false, DARK, ()));
                    let row = Row {
                        tag,
                        reset,
                        ..Row::new(name, end, false)
                    };
                    at(600., row.view(DARK, Some(())))
                };
                let box_of = |end, size: (f32, f32)| {
                    let boxes = row(end);
                    assert_eq!(boxes[0].height, tokens::ROW_HEIGHT);
                    let found = boxes.iter().find(|b| (b.width, b.height) == size);
                    let found = found.unwrap_or_else(|| panic!("{name}: {size:?} in {boxes:?}"));
                    600. - found.x - found.width
                };
                let switch = (tokens::SWITCH_WIDTH, tokens::SWITCH_HEIGHT);
                assert_eq!(box_of(End::fixed(track("on", true, DARK)), switch), 21.);
                let sized = container(Space::new())
                    .width(tokens::ROW_CONTROL)
                    .height(tokens::TEXT_ACTION_HEIGHT);
                let size = (tokens::ROW_CONTROL, tokens::TEXT_ACTION_HEIGHT);
                let end = box_of(End::stepper(sized), size) + tokens::STEP_BLANK;
                assert_eq!(end, 21.);
                let arrow = (tokens::TYPE_16, tokens::TYPE_16);
                let end = box_of(End::opens(""), arrow) + tokens::ARROW_BLANK;
                assert_eq!(end, 21.);
            }
        }
    }

    #[test]
    fn a_value_goes_under_its_name_only_where_both_do_not_fit_and_a_switch_never_does() {
        let row = |name: &str, value: &str, width| {
            let view = || Row::new(name, End::value(value), false).view(DARK, Some(()));
            let shown = crate::ui::line::shown(view(), width);
            (at(width, view())[0].height, shown)
        };
        let long = "The screen of the other device";
        for (name, value, width, folded) in [
            ("Bitrate", "20 Mbps", 266., false),
            ("A", "Itself", 170., false),
            // More than two thirds of the room, and still whole.
            ("A", long, 300., false),
            ("Refresh rate", long, 300., true),
            ("Refresh rate", long, NARROW, false),
        ] {
            let end = wide(value, tokens::FONT_SEMIBOLD);
            assert_eq!(folds(width, || Some(needs(name, end))), folded, "{name}");
            let (drawn, shown) = row(name, value, width);
            assert_eq!(drawn, height(folded, false), "{name}");
            assert_eq!(shown, [name, value]);
        }
        let switch = switch_row("hdr", "HDR".into(), true, "", false, DARK, Some(()));
        assert_eq!(at(316., switch)[0].height, tokens::ROW_HEIGHT);
        let failed = switch_row(
            "hdr",
            "HDR".into(),
            true,
            "Not saved",
            false,
            DARK,
            Some(()),
        );
        assert_eq!(at(316., failed)[0].height, height(false, true));
    }

    #[test]
    fn a_name_that_fits_is_whole_and_its_tag_gives_way() {
        let words = |tagged: bool| {
            let mut row = Row::new("Variable refresh rate", End::value(""), false);
            row.tag = tagged.then(|| tag("Changed for this game", DARK));
            let boxes = at(300., row.view(DARK, Some(())));
            let line = boxes.iter().filter(|b| b.height == tokens::FIELD_LINE);
            (line.map(|b| b.width).fold(0., f32::max), boxes)
        };
        let (alone, _) = words(false);
        let (beside, boxes) = words(true);
        assert_eq!(alone, beside);
        assert!(boxes.iter().all(|b| b.x + b.width <= 300.), "{boxes:?}");
    }

    #[test]
    fn a_row_keeps_one_height_lit_or_not_with_or_without_a_tag() {
        let make = |lit, tag: Option<&str>| -> Element<'static, ()> {
            Row {
                tag: tag.map(|words| super::tag(words, DARK)),
                ..Row::new("Status", End::opens("Beaten"), lit)
            }
            .view(DARK, Some(()))
        };
        let plain = layout_boxes(make(false, None))[0];
        assert_eq!(plain.height, tokens::ROW_HEIGHT);
        assert_eq!(layout_boxes(make(true, Some("Changed")))[0], plain);
    }
}
