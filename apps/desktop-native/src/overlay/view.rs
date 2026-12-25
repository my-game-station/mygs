use super::*;
use crate::accessibility::{self as a11y, Actions, Spec};
use accesskit::{Live as Politeness, Role};
use iced::{
    Alignment, Color,
    Length::Fill,
    Padding, Pixels, Point, Rectangle, Size,
    widget::{Space, button, column, container, mouse_area, row, stack, text},
};
use tokens::{DARK as P, *};

const HEADER: f32 = BUTTON_HEIGHT + 2. * SPACE_3;
const TOP: f32 = BUTTON_HEIGHT + HEADER;
const RIGHT: f32 = 5.;
/// The value of a row.
const VALUE: f32 = 4. * SPACE_10;

impl Live {
    // Overlay.svelte's main inherits the responsive rail and chrome margins in style.css.
    fn left(&self) -> f32 {
        match self.size.width {
            w if w <= 800. => 80.,
            w if w <= 1100. => 164.,
            _ => 196.,
        }
    }
    fn footer(&self) -> String {
        if self.content.is_none() {
            String::new()
        } else if !self.error.is_empty() {
            t(self.language, self.error)
        } else if self.held {
            t(self.language, "overlay.moving")
        } else {
            self.hint.clone()
        }
    }
    fn row_top(&self) -> f32 {
        let mut index = 0;
        let mut y = SPACE_2;
        for group in &self.groups {
            if !group.title.is_empty() {
                y += SECTION_HEIGHT + SPACE_3
            }
            for _ in &group.rows {
                index += 1;
                if index == self.focus {
                    return y;
                }
                y += ROW_HEIGHT + SPACE_2;
            }
            y += SPACE_6 - SPACE_2;
        }
        0.
    }
    pub(super) fn reveal(&mut self) -> Task<Msg> {
        let y = self.row_top();
        let extent = self.size.height - TOP - 2. * SPACE_3 - TYPE_14;
        // With room for the soft edge above and the glow below.
        self.offset = ui::scroll::nearest(
            self.offset,
            extent,
            y - SPACE_3,
            y + SPACE_6
                + ROW_HEIGHT
                + if self.slider.is_some() {
                    TEXT_ACTION_HEIGHT
                } else {
                    0.
                },
        );
        scroll("live", self.offset)
    }
    /// In place of the rows: why there are none, else where they will be.
    fn waiting(&self) -> Element<'_, Msg> {
        if self.error.is_empty() {
            let width = self.size.width - self.left() - RIGHT - 2. * SPACE_4;
            let row = |_| ui::empty::skeleton(width, ROW_HEIGHT, P);
            return column((0..4).map(row)).spacing(SPACE_2).into();
        }
        let again = self.failed().then(|| {
            let lit = self.focus == 1 && !self.pointer;
            let words = t(self.language, "common.retry");
            let button = ui::button::plain(words, None, false, lit, P, Msg::Press(1));
            ui::bound("row:1", button)
        });
        ui::empty::error_line(t(self.language, self.error), again)
    }
    pub fn view(&self) -> Element<'_, Msg> {
        crate::i18n::open(self.language);
        a11y::enable_view(self.accessibility.active);
        let view = ui::mirror::mirror(self.content_view(), ui::rtl());
        a11y::enable_view(false);
        view
    }

    fn content_view(&self) -> Element<'_, Msg> {
        let resume = ui::button::sized(
            t(self.language, "common.resume"),
            None,
            ui::button::Look::Primary,
            self.focus == 0 && !self.pointer && !self.unfocused,
            P,
            Some(Msg::Dismiss),
            // Resume occupies 88.47 logical pixels in the web font.
            Some(2. * BUTTON_HEIGHT + LINE / 2.),
        );
        let resume = a11y::keyed(|| "resume".into(), resume);
        // The list is as wide as the window, so that no glow is cut at its sides.
        let inset = |high: f32| Padding {
            left: self.left() + SPACE_4,
            right: RIGHT + SPACE_4,
            ..Padding::from([high, 0.])
        };
        let mut i = 0;
        let groups = column(self.groups.iter().map(|g| {
            let rows = g
                .rows
                .iter()
                .map(|r| {
                    i += 1;
                    ui::motion::entry(&r.id, self.row(i, r))
                })
                .collect();
            ui::row::group(g.title.clone(), rows, P)
        }))
        .padding(inset(SPACE_2))
        .width(Fill);
        let groups = if self.content.is_some() {
            groups
        } else {
            column![self.waiting()].padding(inset(SPACE_2))
        };
        let body = scrollable(groups)
            .id("live")
            .height(Fill)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::hidden(),
            ))
            .on_scroll(|v| Msg::Offset(v.absolute_offset().y));
        let edge = |degrees| {
            let fade = iced::gradient::Linear::new(iced::Degrees(degrees))
                .add_stop(0., P.bg)
                .add_stop(1., P.bg.scale_alpha(0.));
            let fade = container(Space::new())
                .width(Fill)
                .height(SPACE_3)
                .style(move |_| container::Style {
                    background: Some(fade.into()),
                    ..Default::default()
                });
            container(fade).height(Fill)
        };
        let body = stack![body, edge(180.), edge(0.).align_y(Alignment::End)].height(Fill);
        let footer = self.footer();
        let height = if footer.is_empty() { TYPE_12 } else { TYPE_14 };
        let main = container(column![
            container(resume).padding(inset(SPACE_3)),
            body,
            container(a11y::mark(
                text(footer.clone())
                    .size(TYPE_12)
                    .line_height(Pixels(height))
                    .color(P.muted)
                    .into(),
                || {
                    let error = self.content.is_some() && !self.error.is_empty();
                    Spec {
                        key: Some("overlay-status".into()),
                        ..Spec::live(
                            if error { Role::Alert } else { Role::Status },
                            self.busy()
                                .map_or(footer.clone(), |(_, key)| t(self.language, key)),
                            if error {
                                Politeness::Assertive
                            } else {
                                Politeness::Polite
                            },
                        )
                    }
                }
            ))
            .height(height + 2. * SPACE_3)
            .padding(inset(SPACE_3))
        ])
        .padding(Padding::ZERO.top(BUTTON_HEIGHT))
        .width(Fill)
        .height(Fill)
        .style(|_| container::background(P.bg));
        let main = stack![main];
        let Some(r) = self.current() else {
            return main.into();
        };
        if let Some(i) = self.menu {
            return main.push(self.options(r, i)).into();
        }
        let popup: Element<Msg> = if let Some(d) = &self.draft {
            let lit = self.typing.is_some();
            let field: Element<Msg> = if r.kind == "list" {
                ui::field::lines(&d.lines, lit, P)
                    .id("edit")
                    .on_action(Msg::Lines)
                    .height(ROW_HEIGHT * 2.)
                    .into()
            } else {
                ui::field::input("", &d.text, lit, P)
                    .secure(r.kind == "secret")
                    .id("edit")
                    .on_input(Msg::Draft)
                    .on_submit(Msg::Submit)
                    .into()
            };
            let field = a11y::mark(field, || Spec {
                key: Some("overlay-edit".into()),
                interactive: true,
                value: (r.kind != "secret").then(|| {
                    if r.kind == "list" {
                        d.lines.text()
                    } else {
                        d.text.clone()
                    }
                }),
                ..Spec::new(
                    match r.kind.as_str() {
                        "list" => Role::MultilineTextInput,
                        "secret" => Role::PasswordInput,
                        "number" | "port" => Role::NumberInput,
                        _ => Role::TextInput,
                    },
                    &r.label,
                )
            });
            container(
                container(
                    column![
                        text(&r.label).size(TYPE_14),
                        field,
                        text(t(self.language, self.error))
                            .size(TYPE_12)
                            .color(P.danger),
                        row![
                            ui::button::plain(
                                t(self.language, "common.cancel"),
                                None,
                                false,
                                false,
                                P,
                                Msg::Cancel
                            ),
                            ui::button::plain(
                                t(self.language, "sources.done"),
                                None,
                                true,
                                !lit,
                                P,
                                Msg::Submit
                            )
                        ]
                        .spacing(SPACE_2)
                    ]
                    .spacing(SPACE_3),
                )
                .padding(SPACE_4)
                .max_width(DIALOG_WIDTH)
                .style(|_| container::background(P.surface)),
            )
            .padding(SPACE_4)
            .center(Fill)
            .into()
        } else {
            return main.into();
        };
        let scrim = mouse_area(
            container(Space::new())
                .width(Fill)
                .height(Fill)
                .style(|_| container::background(CHOICE_BACKDROP)),
        )
        .on_press(Msg::Cancel);
        let popup = a11y::mark(popup, || Spec::new(Role::Dialog, &r.label));
        main.push(iced::widget::opaque(scrim))
            .push(popup)
            .push(self.keyboard())
            .into()
    }
    /// The on-screen keyboard over the open text box, while the pad types.
    fn keyboard(&self) -> Option<Element<'_, Msg>> {
        let (osk, field) = (self.typing.as_ref()?, self.field()?);
        Some(crate::osk::card(
            osk,
            &field.0,
            self.current()?.kind == "secret",
            !self.pointer,
            P,
            Msg::Key,
        ))
    }
    fn row(&self, i: usize, r: &Row) -> Element<'static, Msg> {
        if r.kind == "cards" {
            let cards = r.item["cards"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| {
                    use ui::cards::{Entry, Tier};
                    Entry {
                        name: v["label"].as_str().unwrap_or_default().into(),
                        description: v["description"].as_str().unwrap_or_default().into(),
                        hidden: v["hidden"] == true,
                        unlocked: v["unlocked"] == true,
                        date: None,
                        art: None,
                        tier: match v["tier"].as_str() {
                            Some("gold") => Some(Tier::Gold),
                            Some("silver") => Some(Tier::Silver),
                            Some("platinum") => Some(Tier::Platinum),
                            Some("bronze") => Some(Tier::Bronze),
                            _ => None,
                        },
                    }
                })
                .collect::<Vec<_>>();
            return ui::cards::cards(
                &cards,
                self.size.width - self.left() - RIGHT - 2. * SPACE_4,
                P,
            );
        }
        let lit = self.focus == i && self.menu.is_none();
        let blocked = !r.reason.is_empty();
        let mut preview;
        let r = if let Some((_, v)) = self.staged.as_ref().filter(|(id, _)| *id == r.id) {
            preview = r.clone();
            preview.value = v.clone();
            if preview.item.is_object() {
                preview.item["value"] = v.clone()
            }
            &preview
        } else {
            r
        };
        let busy = self.busy().filter(|(id, _)| *id == r.id);
        let tag = if let Some((_, key)) = busy {
            Some(key)
        } else {
            r.own.map(|own| {
                if own {
                    "overlay.changed"
                } else {
                    "context.default"
                }
            })
        };
        let tag = tag.map(|key| t(self.language, key));
        let value = r.display();
        let kind = match r.kind.as_str() {
            "switch" => ui::field::Value::Switch(&r.id, r.value == true),
            "choice" if !blocked => ui::field::Value::Choice(&value),
            "path" => ui::field::Value::Path(&value),
            "multi" => ui::field::Value::Multi(&value),
            _ => ui::field::Value::Plain(&value),
        };
        let reset = (!blocked && r.changed()).then(|| {
            let reset = ui::row::reset(lit && self.reset_focus, P, Msg::Reset(i));
            ui::bound(&format!("reset:{i}"), reset)
        });
        let line = if self.size.width > 1150. {
            ui::field::interactive(
                &r.label,
                ui::field::Beside {
                    tag: tag.as_deref(),
                    reset,
                    ..Default::default()
                },
                kind,
                lit,
                P,
                Msg::Press(i),
                Some(&|delta| Msg::Adjust(i, delta as i32)),
            )
        } else {
            compact(i, r, tag, reset, lit, blocked)
        };
        let line = a11y::mark(line, || Spec {
            key: Some(format!("row:{i}")),
            disabled: blocked || (r.kind == "info" && r.item["copy"] != true),
            expanded: Some(self.menu.is_some() && self.focus == i),
            ..Spec::new(Role::GenericContainer, &r.label)
        });
        let mut line = line;
        if blocked {
            line = stack![
                line,
                container(Space::new())
                    .width(Fill)
                    .height(ROW_HEIGHT)
                    .style(|_| container::background(P.bg.scale_alpha(0.45)))
            ]
            .into()
        }
        if self.slider == Some(i) && !blocked {
            let (lo, hi, step, v) = if r.kind == "stepper" {
                (
                    0.,
                    r.options.len().saturating_sub(1) as f64,
                    1.,
                    r.selected().unwrap_or_default() as f64,
                )
            } else {
                (
                    r.item["min"].as_f64().unwrap_or(0.),
                    r.item["max"].as_f64().unwrap_or(100.),
                    r.item["step"].as_f64().unwrap_or(1.),
                    r.value.as_f64().unwrap_or_default(),
                )
            };
            if hi > lo && step > 0. {
                let track = ui::slider::slider(
                    lo..=hi,
                    v,
                    step,
                    SPACE_4,
                    Msg::Slide,
                    iced::widget::slider::default,
                );
                let semantic = a11y::enabled().then(|| {
                    (
                        Spec {
                            interactive: true,
                            range: Some((v, lo, hi, step)),
                            ..Spec::new(Role::Slider, &r.label)
                        },
                        Actions {
                            click: None,
                            increment: (v < hi).then(|| Msg::Slide((v + step).min(hi))),
                            decrement: (v > lo).then(|| Msg::Slide((v - step).max(lo))),
                            set_number: Some(a11y::NumericAction(std::sync::Arc::new(
                                move |value| {
                                    Msg::Slide(
                                        (lo + ((value - lo) / step).round() * step).clamp(lo, hi),
                                    )
                                },
                            ))),
                        },
                    )
                });
                line = column![
                    line,
                    container(a11y::control(track, semantic)).padding([SPACE_2, SPACE_5])
                ]
                .into();
            }
        }
        if r.sortable() && !blocked {
            let grab = mouse_area(container(Space::new()).width(Fill).height(ROW_HEIGHT))
                .on_press(Msg::Drag(i))
                .on_enter(Msg::Hover(i))
                .on_right_press(Msg::Hold(i));
            line = stack![line, grab].into()
        }
        if self.edited == r.id && r.id.starts_with("display.") && !self.error.is_empty() {
            line = column![
                line,
                text(t(self.language, self.error))
                    .size(TYPE_12)
                    .color(P.danger)
            ]
            .into()
        }
        line
    }
    fn options(&self, r: &Row, index: usize) -> Element<'static, Msg> {
        let mut options: Vec<_> = r
            .options
            .iter()
            .map(|(value, label)| ui::choice::Choice {
                chosen: self
                    .draft
                    .as_ref()
                    .map_or(r.value == *value, |d| d.values.contains(value)),
                ..ui::choice::Choice::new(label.clone())
            })
            .collect();
        if self.draft.is_some() {
            options.extend(ui::choice::options(
                [t(self.language, "sources.done")],
                None,
            ));
        }
        let left = self.left() + SPACE_4;
        let row = Rectangle::new(
            Point::new(left, TOP + self.row_top() - self.offset),
            Size::new(self.size.width - left - SPACE_4 - RIGHT, ROW_HEIGHT),
        );
        let options = ui::choice::Options {
            options,
            focused: Some(index),
            fill: if self.pointer {
                0.
            } else {
                self.transition.value
            },
            palette: P,
        };
        options.open(
            ui::choice::At::Row(row),
            &r.label,
            "option:",
            |option, key| ui::bound(key, option),
            Msg::Pick,
            Msg::Cancel,
        )
    }
}

// Row.svelte uses a narrower control and inset below 1150px.
fn compact(
    i: usize,
    r: &Row,
    tag: Option<String>,
    reset: Option<Element<'static, Msg>>,
    lit: bool,
    blocked: bool,
) -> Element<'static, Msg> {
    let value = |room| {
        let line = ui::dialog::TEXT_LINE;
        ui::dialog::centre(r.display(), FONT_SEMIBOLD, TYPE_14, line, P.fg, room)
    };
    let step = |name: &str, d| {
        crate::accessibility::button(
            container(ui::icon(name, TYPE_16, P.muted))
                .center_x(ARROW_WIDTH)
                .center_y(TEXT_ACTION_HEIGHT),
        )
        .name(|| {
            format!(
                "{} {}",
                if d < 0 { "Decrease" } else { "Increase" },
                r.label
            )
        })
        .padding(0)
        .on_press(Msg::Adjust(i, d))
        .style(|_, _| button::Style::default())
    };
    let control: Element<Msg> = match r.kind.as_str() {
        "switch" => ui::row::track(&r.id, r.value == true, P),
        "choice" if !blocked => {
            let shown = container(value(VALUE - 2. * ARROW_WIDTH))
                .center_x(Fill)
                .clip(true);
            ui::stepper(shown, step).into()
        }
        _ => value(VALUE),
    };
    // A long name or value takes a second line, and the tag is under the name. What needs more
    // than the row is high ends with the row.
    let name = text(r.label.clone()).size(TYPE_14).font(face(650));
    let mut label = column![name.color(P.fg)];
    if let Some(tag) = tag {
        label = label.push(ui::row::tag(&tag, P));
    }
    let line = row![label.width(Fill).clip(true)]
        .extend(reset)
        .push(container(control).center_x(VALUE).clip(true))
        .spacing(SPACE_3)
        .align_y(Alignment::Center);
    let b = crate::accessibility::button(container(line).center_y(ROW_HEIGHT))
        .state(|spec| {
            spec.value = (r.kind != "secret").then(|| r.display());
            match r.kind.as_str() {
                "switch" => {
                    spec.role = Role::Switch;
                    spec.checked = Some(r.value == true);
                }
                "choice" | "multi" => {
                    spec.role = Role::ComboBox;
                    spec.expanded = Some(false);
                }
                _ => {}
            }
        })
        .padding([0., SPACE_4 + LINE])
        .width(Fill)
        .on_press(Msg::Press(i))
        .style(move |_, status| {
            let is = ui::row::Ground::button(status, lit);
            let (background, border) = ui::row::ground(is, P);
            button::Style {
                background,
                border,
                ..Default::default()
            }
        });
    ui::motion::animate(b, ui::motion::Effect::Row, lit, true, Color::TRANSPARENT)
}
