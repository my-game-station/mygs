//! Measurement cards share the controller test's live sample and history.
use super::*;
use crate::i18n::{tr, tr_with};
use art::css;
use iced::widget::{column, svg};
fn stat<'a>(
    label: &'static str,
    value: String,
    ink: iced::Color,
    p: Palette,
) -> Element<'a, Message> {
    column![
        text(label).size(tokens::TYPE_12).color(p.muted),
        text(value)
            .font(tokens::face(750))
            .size(tokens::TYPE_16)
            .color(ink)
    ]
    .into()
}
pub(super) fn sticks(l: &Live, p: Palette) -> Element<'static, Message> {
    let mut cells = row![].spacing(tokens::SPACE_3);
    for (i, s) in l.stats.sticks.iter().enumerate() {
        let r = &l.reading_data;
        let x = n(&r["axes"][i * 2]);
        let y = n(&r["axes"][i * 2 + 1]);
        let position = |x: f64, y: f64| format!("{},{}", 50. + 40. * x, 50. + 40. * y);
        let trail = s
            .trail
            .iter()
            .map(|[x, y]| position(*x, *y))
            .collect::<Vec<_>>()
            .join(" ");
        let reach = s
            .reach
            .iter()
            .enumerate()
            .filter(|(_, v)| **v > 0.)
            .map(|(index, r)| {
                let angle =
                    (index as f64 + 0.5) * std::f64::consts::TAU / 36. - std::f64::consts::PI;
                position(angle.cos() * r, angle.sin() * r)
            })
            .collect::<Vec<_>>()
            .join(" ");
        let line = css(p.line);
        let ok = css(p.ok);
        let xml = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" fill="none">
 <rect width="100" height="100" rx="6.6" fill="{}"/>
 <circle cx="50" cy="50" r="40" stroke="{line}" stroke-width=".8" stroke-dasharray="1.5 1.5"/>
 <g stroke="{line}" stroke-opacity=".6" stroke-width=".5"><circle cx="50" cy="50" r="20" stroke-dasharray="1.5 1.5"/><path d="M10 50H90M50 10V90"/></g>
 <polygon points="{reach}" fill="{ok}" fill-opacity=".1" stroke="{ok}" stroke-width=".8"/>
 <polyline points="{trail}" stroke="{}" stroke-width=".6" opacity=".55"/>
 <circle cx="{}" cy="{}" r="2.6" fill="{}"/></svg>"#,
            css(p.bg),
            css(p.accent),
            50. + 40. * x,
            50. + 40. * y,
            css(p.fg)
        );
        let plot = svg(svg::Handle::from_memory(xml.into_bytes()))
            .width(Length::Fill)
            .height(tokens::DEVICE_CARD_HEIGHT - tokens::JOB_BAR_HEIGHT);
        let label = if i == 0 { tr("Left") } else { tr("Right") };
        let err = s
            .circularity()
            .map_or_else(|| "–".into(), |v| format!("{:.1}%", 100. * v));
        let drift = s.drift.map_or_else(|| "–".into(), |v| format!("{v:.3}"));
        let tone = match s.drift {
            Some(v) if v > 0.08 => p.warn,
            Some(_) => p.ok,
            None => p.fg,
        };
        let stats = row![
            stat(tr("Error"), err, p.fg, p),
            stat(tr("Drift"), drift, tone, p)
        ]
        .spacing(tokens::SPACE_4);
        cells = cells.push(
            column![
                row![
                    super::line(label.into(), p.muted),
                    Space::new().width(Length::Fill),
                    text(format!("{x:.2}, {y:.2}"))
                        .size(tokens::TYPE_14)
                        .font(tokens::face(650))
                ],
                ui::motion::baseline(plot, tokens::LINE),
                stats
            ]
            .spacing(tokens::SPACE_2)
            .width(Length::Fill),
        );
    }
    cells.into()
}
pub(super) fn triggers(l: &Live, p: Palette) -> Element<'static, Message> {
    let mut cells = row![].spacing(tokens::SPACE_3);
    for i in 0..2 {
        let v = n(&l.reading_data["buttons"][6 + i]).clamp(0., 1.);
        let peak = l.stats.peak[i].clamp(0., 1.);
        let label = format!(
            "{} · {}",
            l.pad.model()["labels"][6 + i].as_str().unwrap(),
            [tr("Left trigger"), tr("Right trigger")][i]
        );
        let xml = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 140"><clipPath id="tube"><rect width="18" height="140" rx="8"/></clipPath><g clip-path="url(#tube)"><rect width="18" height="140" fill="{}"/><rect y="{}" width="18" height="{}" fill="{}"/><rect y="{}" width="18" height="2" fill="{}"/></g></svg>"#,
            css(p.bg),
            140. - 140. * v,
            140. * v,
            css(p.accent),
            if peak > 0. { 138. - 140. * peak } else { 140. },
            css(p.fg)
        );
        let height = tokens::DEVICE_CARD_HEIGHT + tokens::SPACE_3;
        let tube = svg(svg::Handle::from_memory(xml.into_bytes()))
            .width(tokens::SWITCH_KNOB)
            .height(height);
        let tick = |v| text(v).size(tokens::TYPE_11).color(p.muted);
        let scale = column![
            tick("100"),
            Space::new().height(Length::Fill),
            tick("50"),
            Space::new().height(Length::Fill),
            tick("0")
        ]
        .height(height)
        .align_x(iced::Alignment::End);
        let pct = |x: f64| format!("{}%", (x * 100.).round());
        let stats = column![
            stat(
                tr("Peak"),
                if peak > 0. { pct(peak) } else { "–".into() },
                p.fg,
                p
            ),
            stat(
                tr("Release"),
                l.stats.release[i].map_or_else(|| "–".into(), pct),
                p.fg,
                p
            )
        ]
        .spacing(tokens::SPACE_2);
        let big = row![
            text((v * 100.).round().to_string())
                .size(tokens::TYPE_28)
                .font(tokens::face(750)),
            text("%").size(tokens::TYPE_12).color(p.muted)
        ]
        .align_y(iced::Alignment::End);
        cells = cells.push(
            column![
                line(label, p.muted),
                big,
                row![scale, tube, stats]
                    .spacing(tokens::SPACE_2)
                    .align_y(iced::Alignment::Center)
            ]
            .spacing(tokens::SPACE_2)
            .width(Length::Fill),
        )
    }
    cells.into()
}
pub(super) fn axis<'a>(v: f64, p: Palette) -> Element<'a, Message> {
    let width = v.abs().min(1.) * 50.;
    let xml = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 4" preserveAspectRatio="none"><rect width="100" height="4" rx="2" fill="{}"/><rect x="{}" width="{width}" height="4" fill="{}"/></svg>"#,
        css(p.line),
        if v < 0. { 50. - width } else { 50. },
        css(p.accent)
    );
    svg(svg::Handle::from_memory(xml.into_bytes()))
        .width(Length::Fill)
        .height(tokens::SPACE_1)
        .content_fit(iced::ContentFit::Fill)
        .into()
}
pub(super) fn raw(reading: &Value, len: usize, p: Palette) -> Element<'static, Message> {
    let mut values = column![].spacing(tokens::LINE);
    let number = |v: String| {
        text(v)
            .font(tokens::face(650))
            .size(tokens::TYPE_12)
            .line_height(iced::Pixels(tokens::TYPE_16))
    };
    for start in (0..len).step_by(6) {
        let mut cells = row![].spacing(tokens::LINE);
        for i in start..start + 6 {
            if i >= len {
                cells = cells.push(Space::new().width(Length::Fill));
                continue;
            }
            let v = n(&reading["buttons"][i]);
            let body = column![
                text(format!("B{i}"))
                    .size(tokens::TYPE_12)
                    .line_height(iced::Pixels(tokens::TYPE_16))
                    .color(if v > 0.5 { p.fg } else { p.muted }),
                number(format!("{v:.2}"))
            ];
            cells = cells.push(
                container(body)
                    .padding([tokens::SPACE_1, tokens::SPACE_2])
                    .width(Length::Fill)
                    .height(tokens::SPACE_10)
                    .style(move |_| container::Style {
                        background: Some(
                            if v > 0.5 {
                                p.accent_soft
                            } else {
                                p.bg.scale_alpha(0.8)
                            }
                            .into(),
                        ),
                        ..Default::default()
                    }),
            );
        }
        values = values.push(cells);
    }
    let mut axes = column![].spacing(tokens::SPACE_2);
    for (i, label) in [
        tr("Left stick X"),
        tr("Left stick Y"),
        tr("Right stick X"),
        tr("Right stick Y"),
    ]
    .iter()
    .enumerate()
    {
        let v = n(&reading["axes"][i]);
        axes = axes.push(
            row![
                text(format!("A{i}")).size(tokens::TYPE_14).color(p.muted),
                text(*label).size(tokens::TYPE_12).width(Length::Fill),
                axis(v, p),
                number(format!("{v:.4}"))
            ]
            .spacing(tokens::SPACE_2)
            .align_y(iced::Alignment::Center),
        )
    }
    column![ui::motion::baseline(values, tokens::LINE), axes]
        .spacing(tokens::SPACE_3)
        .into()
}
pub(super) fn grips<'a>(p: Palette, active: [bool; 2]) -> Element<'a, Message> {
    let mut grips = row![].spacing(tokens::SPACE_2);
    for (i, (title, kind)) in [
        (tr("Left grip"), tr("Strong · slow")),
        (tr("Right grip"), tr("Light · fast")),
    ]
    .iter()
    .enumerate()
    {
        let lit = active[i];
        let words = column![
            container(
                text(*title)
                    .font(tokens::FONT_BOLD)
                    .size(tokens::TYPE_14)
                    .line_height(iced::Pixels(tokens::FIELD_LINE))
            )
            .height(Length::Fill),
            container(
                text(*kind)
                    .size(tokens::TYPE_14)
                    .color(p.muted)
                    .line_height(iced::Pixels(tokens::FIELD_LINE))
            )
            .height(Length::Fill)
        ]
        .spacing(tokens::SPACE_1)
        .align_x(iced::Alignment::Center);
        grips = grips.push(
            container(words)
                .padding([
                    tokens::SPACE_4 + tokens::LINE,
                    tokens::SPACE_2 + tokens::LINE,
                ])
                .center(Length::Fill)
                .style(move |_| container::Style {
                    background: lit.then_some(p.accent_soft.into()),
                    border: Border {
                        radius: tokens::RADIUS_CONTROL.into(),
                        width: tokens::LINE,
                        color: if lit { p.accent } else { p.line },
                    },
                    ..Default::default()
                }),
        );
    }
    grips.into()
}

pub(super) fn motion<'a>(r: &Value, touch: bool, p: Palette) -> Element<'a, Message> {
    let mut panel = column![].spacing(tokens::SPACE_3);
    if touch {
        let mut area = iced::widget::stack![
            container(Space::new())
                .width(Length::Fill)
                .height(tokens::SQUARE_CARD + tokens::SPACE_3)
                .style(move |_| container::Style {
                    background: Some(p.bg.into()),
                    ..plain(p)
                })
        ];
        let mut fingers = row![].spacing(tokens::SPACE_2);
        for i in 0..2 {
            let point = &r["touches"][i];
            let value = if point.is_object() {
                let x = n(&point["x"]).clamp(0., 1.);
                let y = n(&point["y"]).clamp(0., 1.);
                let dot = container(text((i + 1).to_string()).size(tokens::TYPE_12))
                    .center(tokens::SECTION_HEIGHT)
                    .style(move |_| container::Style {
                        background: Some(p.accent.into()),
                        border: Border {
                            radius: tokens::RADIUS_ROUND.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                area = area.push(container(dot).padding(iced::Padding {
                    left: (x * 320.) as f32,
                    top: (y * 150.) as f32,
                    ..Default::default()
                }));
                format!("{}, {}", (x * 100.).round(), (y * 100.).round())
            } else {
                "–".to_string()
            };
            if i == 1 {
                fingers = fingers.push(Space::new().width(Length::Fill))
            }
            fingers = fingers.push(line(
                tr_with("Finger {n}: {value}", &[("n", &(i + 1)), ("value", &value)]),
                p.muted,
            ));
        }
        panel = panel.push(area).push(fingers);
    }
    let mut axes = column![].spacing(tokens::SPACE_2);
    for (i, k) in [tr("Pitch"), tr("Roll"), tr("Yaw")].iter().enumerate() {
        let v = n(&r["gyro"][i]);
        let display = if r["gyro"].is_array() {
            format!("{v:.0}°/s")
        } else {
            "–".into()
        };
        axes = axes.push(
            row![
                text(*k)
                    .size(tokens::TYPE_12)
                    .width(tokens::SPACE_12)
                    .color(p.muted),
                axis(v / 360., p),
                container(text(display).size(tokens::TYPE_12).font(tokens::face(650)))
                    .align_right(tokens::DEVICE_ICON_INFO)
            ]
            .spacing(tokens::SPACE_2)
            .align_y(iced::Alignment::Center),
        )
    }
    panel.push(axes).into()
}
