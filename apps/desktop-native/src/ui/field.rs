//! Setting fields consume values and report edits. No settings store or host access.
use super::{
    icon, motion,
    row::{End, Row, ellipsis},
};
use crate::accessibility::{self as a11y, Actions, Spec};
use crate::i18n::{tr, tr_with};
use crate::tokens::{self, Palette};
use accesskit::Role;
use iced::{
    Alignment, Border, Element, Length,
    widget::{Space, button, column, container, row, text, text_editor, text_input},
};

pub fn number(
    draft: &str,
    integer: bool,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<f64, String> {
    let n = draft
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or(tr("Enter a number"))?;
    if integer && n.fract() != 0. {
        return Err(tr("Use a whole number").into());
    }
    if min.is_some_and(|v| n < v) || max.is_some_and(|v| n > v) {
        let bound = |v: Option<f64>| v.map_or_else(|| tr("any").into(), |v| v.to_string());
        return Err(tr_with(
            "Use {min} to {max}",
            &[("min", &bound(min)), ("max", &bound(max))],
        ));
    }
    Ok(n)
}
pub fn port(draft: &str, min: u16, max: u16) -> Option<u16> {
    if !draft.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    draft.parse().ok().filter(|n| (min..=max).contains(n))
}

#[derive(Clone, Debug)]
pub struct MultiChoice {
    pub chosen: Vec<usize>,
    pub min: usize,
    pub max: usize,
}
impl MultiChoice {
    pub fn toggle(&mut self, i: usize) {
        if self.chosen.contains(&i) {
            self.chosen.retain(|x| *x != i)
        } else {
            self.chosen.push(i)
        }
    }
    pub fn done(&self) -> Option<&[usize]> {
        (self.min..=self.max)
            .contains(&self.chosen.len())
            .then_some(&self.chosen)
    }
}

#[derive(Clone, Copy)]
pub enum Value<'a> {
    /// The setting's key, and whether it is on.
    Switch(&'a str, bool),
    Plain(&'a str),
    Choice(&'a str),
    Number(&'a str),
    Path(&'a str),
    Multi(&'a str),
    List(&'a str),
    Segments(&'a [&'a str], usize),
    Text(&'a str),
    Colour(&'a str),
}

impl Value<'_> {
    /// What its row needs to show it whole beside `name`, as `row::folds` asks.
    pub fn needs(&self, name: &str) -> Option<f32> {
        let words = |v: &str| super::row::wide(v, tokens::FONT_SEMIBOLD);
        let end = match self {
            Self::Switch(..)
            | Self::Plain("")
            | Self::Path("")
            | Self::Multi("")
            | Self::List("") => return None,
            Self::Plain(v) => words(v),
            Self::Path(v) | Self::Multi(v) | Self::List(v) => {
                words(v) + tokens::TYPE_16 + tokens::SPACE_1 - tokens::ARROW_BLANK
            }
            Self::Choice(_) | Self::Number(_) => self.width() - tokens::STEP_BLANK,
            Self::Segments(..) | Self::Text(_) => self.width(),
            Self::Colour(v) => tokens::SWATCH + tokens::SPACE_2 + words(v),
        };
        Some(super::row::needs(name, end))
    }
    /// Of a control that is not as wide as its words.
    fn width(&self) -> f32 {
        match self {
            Self::Segments(items, _) if items.len() > 2 => tokens::SEGMENTS_WIDTH,
            _ => tokens::ROW_CONTROL,
        }
    }
}

/// The ground and edge of a text box, for one line and many.
fn ground(on: bool, p: Palette) -> (iced::Background, Border) {
    let ground = if on {
        tokens::mix(p.accent, p.bg, tokens::FOCUS_TINT.a)
    } else {
        p.bg
    };
    let border = Border {
        radius: tokens::RADIUS_CONTROL.into(),
        width: tokens::LINE,
        color: p.line,
    };
    (ground.into(), border)
}

/// Every text box of one line. `lit` is the app's own focus on it.
pub fn input<'a, M: Clone + 'a>(
    placeholder: &str,
    value: &str,
    lit: bool,
    p: Palette,
) -> text_input::TextInput<'a, M> {
    text_input(placeholder, value)
        .size(tokens::TYPE_14)
        .padding([tokens::INPUT_PAD, tokens::SPACE_2])
        .style(move |_, status| {
            let on = lit || matches!(status, text_input::Status::Focused { .. });
            let (background, border) = ground(on, p);
            text_input::Style {
                background,
                border,
                icon: p.muted,
                placeholder: if on { p.muted } else { p.placeholder },
                value: p.fg,
                selection: p.accent_soft,
            }
        })
}

/// Every text box that takes several lines.
pub fn lines<M: Clone>(
    content: &text_editor::Content,
    lit: bool,
    p: Palette,
) -> text_editor::TextEditor<'_, iced::advanced::text::highlighter::PlainText, M> {
    text_editor(content)
        .size(tokens::TYPE_14)
        .padding([tokens::INPUT_PAD, tokens::SPACE_2])
        .style(move |_, status| {
            let on = lit || matches!(status, text_editor::Status::Focused { .. });
            let (background, border) = ground(on, p);
            text_editor::Style {
                background,
                border,
                placeholder: if on { p.muted } else { p.placeholder },
                value: p.fg,
                selection: p.accent_soft,
            }
        })
}

/// The content of `lines` after the on-screen keyboard typed `text`.
pub fn typed(text: &str) -> text_editor::Content {
    let mut content = text_editor::Content::with_text(text);
    content.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
    content
}

/// What typing in a box sends, and what Enter does.
type Live<M> = (Box<dyn Fn(String) -> M>, M);

/// A text field under its label, in a dialog. `key` is its focus key and widget id.
pub struct Entry<'s> {
    pub key: &'s str,
    pub label: &'s str,
    /// The label stands above the box. Without, it is only said.
    pub caption: bool,
    pub value: &'s str,
    /// In the empty box.
    pub hint: &'s str,
    pub secret: bool,
    pub focused: bool,
    /// On a centred card's axis: the label muted, label and text centred.
    pub centred: bool,
}

impl Entry<'_> {
    /// `live` is what typing and Enter send; without it the box takes nothing.
    pub fn view<'a, M: Clone + 'static>(self, p: Palette, live: Option<Live<M>>) -> Element<'a, M> {
        let Self {
            key,
            label,
            caption,
            value,
            hint,
            secret,
            focused,
            centred,
        } = self;
        let works = live.is_some();
        let mut input = self::input(hint, value, focused, p)
            .secure(secret)
            .id(key.to_owned())
            .line_height(text::LineHeight::Absolute(iced::Pixels(tokens::SPACE_5)))
            .padding(tokens::SPACE_3)
            .align_x(if centred {
                iced::alignment::Horizontal::Center
            } else {
                iced::alignment::Horizontal::Left
            });
        if let Some((typed, submit)) = live {
            input = input.on_input(typed).on_submit(submit);
        }
        let role = if secret {
            Role::PasswordInput
        } else {
            Role::TextInput
        };
        let entry = a11y::entry(input, label, role, Some(value), works);
        let entry = super::named(key, label, entry);
        if !caption {
            return entry;
        }
        let caption = text(super::words(label))
            .size(tokens::TYPE_14)
            .shaping(text::Shaping::Advanced)
            .line_height(iced::Pixels(tokens::FIELD_LINE));
        let caption = if centred {
            container(caption.color(p.muted)).center_x(Length::Fill)
        } else {
            container(caption)
        };
        column![caption, entry].spacing(tokens::SPACE_2).into()
    }
}

pub fn field<'a, M: Clone + 'static>(
    label: &str,
    value: Value<'_>,
    focused: bool,
    p: Palette,
    press: M,
) -> Element<'a, M> {
    tagged(label, None, value, focused, p, press)
}
pub fn tagged<'a, M: Clone + 'static>(
    label: &str,
    tag: Option<&str>,
    value: Value<'_>,
    focused: bool,
    p: Palette,
    press: M,
) -> Element<'a, M> {
    let beside = Beside {
        tag,
        ..Default::default()
    };
    interactive(label, beside, value, focused, p, press, None)
}

/// What a field shows besides its name and value.
pub struct Beside<'s, 'a, M> {
    pub tag: Option<&'s str>,
    /// The way back of a changed value.
    pub reset: Option<Element<'a, M>>,
    /// Why the last change failed; the field stays usable.
    pub error: &'s str,
}
impl<M> Default for Beside<'_, '_, M> {
    fn default() -> Self {
        Self {
            tag: None,
            reset: None,
            error: "",
        }
    }
}

/// Keep the row as the sole directional target. Pointer-only arrows and
/// segments publish relative changes to the same reducer as Left and Right.
pub fn interactive<'a, M: Clone + 'static>(
    label: &str,
    beside: Beside<'_, 'a, M>,
    value: Value<'_>,
    focused: bool,
    p: Palette,
    press: M,
    adjust: Option<&dyn Fn(i64) -> M>,
) -> Element<'a, M> {
    use Value::*;
    let semantic = a11y::enabled().then(|| {
        let mut spec = Spec::button(label, true);
        match value {
            Switch(_, on) => {
                spec.role = Role::Switch;
                spec.checked = Some(on);
            }
            Choice(v) | List(v) | Multi(v) => {
                spec.role = Role::ComboBox;
                spec.expanded = Some(false);
                spec.value = Some(v.into());
            }
            Number(v) => {
                spec.role = Role::SpinButton;
                spec.value = Some(v.into());
            }
            Plain(v) | Path(v) | Text(v) | Colour(v) => {
                spec.value = Some(v.into());
            }
            Segments(options, selected) => {
                spec.value = options.get(selected).map(|v| (*v).to_owned());
            }
        }
        let actions = Actions {
            click: Some(press.clone()),
            increment: adjust.map(|change| change(1)),
            decrement: adjust.map(|change| change(-1)),
            set_number: None,
        };
        (spec, actions)
    });
    let words = |v: &str| ellipsis(v.to_owned(), tokens::TYPE_14, tokens::FONT_SEMIBOLD, p.fg);
    let width = value.width();
    let step = |name: &str, delta: i64| -> Element<'a, M> {
        let glyph = container(icon(name, tokens::TYPE_16, p.muted))
            .center_x(tokens::ARROW_WIDTH)
            .center_y(tokens::TEXT_ACTION_HEIGHT);
        if let Some(change) = adjust {
            button(glyph)
                .on_press(change(delta))
                .padding(0)
                .style(move |_, status| button::Style {
                    background: matches!(status, button::Status::Hovered | button::Status::Pressed)
                        .then_some(p.accent_soft.into()),
                    border: Border {
                        radius: tokens::RADIUS_CONTROL.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into()
        } else {
            glyph.into()
        }
    };
    let end = match value {
        Switch(key, on) => End::fixed(super::row::track(key, on, p)),
        Plain(v) => End::value(v),
        Choice(v) | Number(v) => {
            let value = container(words(v)).center_x(Length::Fill);
            End::stepper(super::stepper(value, step).width(width))
        }
        Path(v) | Multi(v) | List(v) => End::opens(v),
        Colour(v) => {
            let c = tokens::swatch(v).unwrap_or(p.muted);
            End::wide(
                row![
                    container(Space::new())
                        .width(tokens::SWATCH)
                        .height(tokens::SWATCH)
                        .style(move |_| container::Style {
                            background: Some(c.into()),
                            border: Border {
                                radius: tokens::RADIUS_ROUND.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }),
                    words(v)
                ]
                .width(Length::Shrink)
                .spacing(tokens::SPACE_2)
                .align_y(Alignment::Center),
            )
        }
        Text(v) => End::wide(
            container(words(v))
                .padding([0., tokens::FIELD_PAD])
                .center_y(tokens::FIELD_HEIGHT)
                .width(width)
                .style(move |_| surface(p.bg, p.line)),
        ),
        Segments(opts, selected) => {
            let mut segments = row![].spacing(tokens::SEGMENT_GAP);
            for (i, v) in opts.iter().enumerate() {
                let active = i == selected;
                let segment = container(
                    text((*v).to_owned())
                        .size(tokens::TYPE_12)
                        .font(tokens::FONT_SEMIBOLD)
                        .shaping(iced::widget::text::Shaping::Advanced)
                        .color(if active { p.on_accent } else { p.muted }),
                )
                .center_x(Length::Fill)
                .center_y(tokens::SPACE_6)
                .style(move |_| {
                    if active {
                        surface(p.accent, p.accent)
                    } else {
                        Default::default()
                    }
                });
                segments = if let Some(change) = adjust {
                    let press = Some(change(i as i64 - selected as i64));
                    let semantic = a11y::press(
                        || Spec {
                            role: Role::RadioButton,
                            checked: Some(active),
                            ..Spec::button(*v, true)
                        },
                        &press,
                    );
                    segments.push(a11y::control(
                        button(segment)
                            .width(Length::Fill)
                            .padding(0)
                            .on_press_maybe(press)
                            .style(|_, _| button::Style::default())
                            .into(),
                        semantic,
                    ))
                } else {
                    segments.push(segment)
                };
            }
            End::wide(
                container(segments)
                    .width(width)
                    .padding(tokens::SPACE_1)
                    .style(move |_| surface(p.bg, p.line)),
            )
        }
    };
    Row {
        tag: beside.tag.map(|words| super::row::tag(words, p)),
        reset: beside.reset,
        note: super::row::failed(beside.error, p),
        ..Row::new(label, end, focused)
    }
    .said(p, Some(press), semantic)
}
/// The text and port forms share a slot. Their owners supply the `input`, its id,
/// submit and draft handling so a focus operation can reach the live field.
pub fn text_row<'a, M: Clone + 'static>(
    label: String,
    input: iced::widget::TextInput<'a, M>,
    value: Option<&str>,
    error: &str,
    numeric: bool,
    lit: bool,
    p: Palette,
) -> Element<'a, M> {
    let pad = if numeric {
        tokens::SPACE_2
    } else {
        tokens::UTILITY_GAP
    };
    let field = input
        .size(tokens::TYPE_14)
        .font(tokens::FONT_SEMIBOLD)
        .width(tokens::ROW_CONTROL)
        .padding([pad, tokens::FIELD_PAD])
        .line_height(iced::Pixels(tokens::SWATCH));
    let field = a11y::mark(field.into(), || Spec {
        interactive: true,
        value: value.map(str::to_owned),
        ..Spec::new(
            if value.is_none() {
                Role::PasswordInput
            } else if numeric {
                Role::NumberInput
            } else {
                Role::TextInput
            },
            &label,
        )
    });
    let row = Row {
        note: super::row::failed(error, p),
        ..Row::new(label, End::wide(field), lit)
    };
    let line = container(row.parts(p, p.fg, p.fg))
        .width(Length::Fill)
        .style(move |_| super::row::plain(super::row::Ground::Rest, p));
    motion::animate(
        line,
        motion::Effect::Row,
        lit,
        true,
        iced::Color::TRANSPARENT,
    )
}

fn surface(bg: iced::Color, line: iced::Color) -> container::Style {
    container::Style {
        background: Some(bg.into()),
        border: Border {
            radius: tokens::RADIUS_CONTROL.into(),
            width: tokens::LINE,
            color: line,
        },
        ..Default::default()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_text_row_is_as_high_as_other_rows_and_says_what_is_wrong_under_its_name() {
        for error in ["", "Use 1024 to 65535"] {
            let field = text_row::<()>(
                "Port".into(),
                input("", "80", false, tokens::DARK),
                Some("80"),
                error,
                true,
                true,
                tokens::DARK,
            );
            let boxes = crate::input::layout_boxes(field);
            let height = super::super::row::height(false, !error.is_empty());
            assert_eq!(boxes[0].height, height);
            assert!(boxes.iter().any(|b| b.width == 180. && b.height == 34.));
        }
    }

    #[test]
    fn validate_number_and_port() {
        assert_eq!(number(" 2 ", true, None, Some(2.)), Ok(2.));
        for n in ["", "NaN", "inf", "2.3", "3"] {
            assert!(number(n, true, None, Some(2.)).is_err())
        }
        for v in ["+1234", " 1234", "65536", "1023", "12.5"] {
            assert_eq!(port(v, 1024, 65535), None)
        }
        assert_eq!(port("65535", 1024, 65535), Some(65535));
    }
    #[test]
    fn done_checks_bounds_without_losing_draft() {
        let mut m = MultiChoice {
            chosen: vec![0],
            min: 1,
            max: 2,
        };
        m.toggle(0);
        assert_eq!(m.done(), None);
        m.toggle(2);
        m.toggle(1);
        m.toggle(0);
        assert_eq!(m.done(), None);
        m.toggle(1);
        assert_eq!(m.done(), Some([2, 0].as_slice()));
    }
    #[test]
    fn fields_keep_height_on_focus() {
        for focus in [true, false] {
            let boxes = crate::input::layout_boxes(field(
                "Choice",
                Value::Choice("Medium"),
                focus,
                tokens::DARK,
                (),
            ));
            assert_eq!(boxes[0].height, 58.);
        }
    }
}

/// Keep blank rows and a trailing newline during editing, dropping only empty
/// lines in the value returned to the owner.
#[derive(Default)]
pub struct LinesField(pub String);
impl LinesField {
    pub fn values(&self) -> Vec<&str> {
        self.0.lines().filter(|line| !line.is_empty()).collect()
    }
    pub fn sync(&mut self, value: &[String]) {
        if self.values() != value {
            self.0 = value.join("\n")
        }
    }
}
#[test]
fn lines_keep_the_draft_until_an_external_edit() {
    let mut lines = LinesField("one\r\n\n two \n".into());
    lines.sync(&["one".into(), " two ".into()]);
    assert!(lines.0.ends_with('\n'));
    lines.sync(&["replace".into()]);
    assert_eq!(lines.0, "replace");
}

/// Expanded slider. Pointer movement indexes the same legal stops as the pad.
pub fn slider<'a, M: Clone + 'static>(
    control: Element<'a, M>,
    label: &str,
    values: &'a [i64],
    range: Option<(i64, i64, i64)>,
    value: i64,
    change: impl Fn(i64) -> M + Clone + Send + Sync + 'static,
) -> Element<'a, M> {
    let (min, max, step, at) = if values.len() > 1 {
        (
            0,
            values.len() as i64 - 1,
            1,
            values.iter().position(|&v| v == value).unwrap_or_default() as i64,
        )
    } else if let Some((lo, hi, by)) = range
        && hi > lo
    {
        (lo, hi, by.max(1), value)
    } else {
        return control;
    };
    let resolve = |i: i64| {
        if values.len() > 1 {
            values[i.clamp(min, max) as usize]
        } else {
            i.clamp(min, max)
        }
    };
    let semantic = a11y::enabled().then(|| {
        (
            Spec {
                interactive: true,
                range: Some((
                    value as f64,
                    resolve(min) as f64,
                    resolve(max) as f64,
                    step as f64,
                )),
                expanded: Some(true),
                ..Spec::new(Role::Slider, label)
            },
            Actions {
                click: None,
                increment: (at < max).then(|| change(resolve(at + step))),
                decrement: (at > min).then(|| change(resolve(at - step))),
                set_number: Some(a11y::NumericAction(std::sync::Arc::new({
                    let stops = values.to_vec();
                    let change = change.clone();
                    move |requested| {
                        let next = if stops.len() > 1 {
                            stops
                                .iter()
                                .copied()
                                .min_by(|a, b| {
                                    (*a as f64 - requested)
                                        .abs()
                                        .total_cmp(&(*b as f64 - requested).abs())
                                })
                                .unwrap_or(value)
                        } else {
                            let nearest = ((requested - min as f64) / step as f64).round()
                                * step as f64
                                + min as f64;
                            (nearest as i64).clamp(min, max)
                        };
                        change(next)
                    }
                }))),
            },
        )
    });
    let track = super::slider::slider(
        min as f64..=max as f64,
        at as f64,
        step as f64,
        tokens::SPACE_4,
        move |v| {
            let i = v.round() as i64;
            change(if values.len() > 1 {
                values[i.clamp(0, max) as usize]
            } else {
                i
            })
        },
        iced::widget::slider::default,
    );
    column![
        control,
        container(a11y::control(track, semantic)).padding([tokens::SPACE_2, tokens::SPACE_5])
    ]
    .into()
}
