mod plots;
use super::*;
use crate::i18n::{later, tr, tr_with};
use iced::widget::column;
use std::collections::VecDeque;
pub(super) const RESET: &str = "devices:reset";
/// The one box whose tag is no chip.
const RAW: &str = later("Raw data");
const PATTERNS: [&[[u64; 3]]; 4] = [
    &[[1, 0, 800]],
    &[[0, 1, 800]],
    &[
        [1, 1, 150],
        [0, 0, 120],
        [1, 1, 150],
        [0, 0, 120],
        [1, 1, 150],
    ],
    &[[1, 0, 300], [0, 1, 300], [1, 0, 300], [0, 1, 300]],
];
const LIGHTS: [&str; 5] = ["#3b82f6", "#ef4444", "#22c55e", "#ec4899", "off"];
const EFFECTS: [&str; 4] = ["off", "resistance", "weapon", "vibrate"];
fn bytes(color: &str) -> [u8; 3] {
    let Some(hex) = color
        .strip_prefix('#')
        .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return [0; 3];
    };
    std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
}
#[derive(Debug, Default)]
struct Stick {
    reach: Vec<f64>,
    trail: VecDeque<[f64; 2]>,
    drift: Option<f64>,
}
impl Stick {
    fn record(&mut self, x: f64, y: f64) {
        let radius = x.hypot(y);
        if radius < 0.25 {
            self.drift = Some(radius)
        }
        if radius > 0.5 {
            let sector = ((y.atan2(x) / std::f64::consts::TAU + 0.5) * 36.).floor() as usize % 36;
            self.reach.resize(36, 0.);
            self.reach[sector] = self.reach[sector].max(radius);
        }
        if self.trail.back() != Some(&[x, y]) {
            self.trail.push_back([x, y]);
            if self.trail.len() > 240 {
                self.trail.pop_front();
            }
        }
    }
    fn circularity(&self) -> Option<f64> {
        let reached = self.reach.iter().filter(|r| **r > 0.);
        let count = reached.clone().count();
        (count >= 30).then(|| reached.map(|r| (1. - r).abs()).sum::<f64>() / count as f64)
    }
}
#[derive(Debug, Default)]
struct Measurements {
    tested: [bool; 23],
    sticks: [Stick; 2],
    peak: [f64; 2],
    release: [Option<f64>; 2],
    touched: bool,
    moved: bool,
}
fn n(v: &Value) -> f64 {
    v.as_f64().unwrap_or_default()
}
impl Measurements {
    fn record(&mut self, r: &Value) {
        for (i, tested) in self.tested.iter_mut().enumerate() {
            *tested |= n(&r["buttons"][i]) > 0.5;
        }
        for axes in r["trail"]
            .as_array()
            .into_iter()
            .flatten()
            .chain([&r["axes"]])
        {
            for (i, stick) in self.sticks.iter_mut().enumerate() {
                stick.record(n(&axes[2 * i]), n(&axes[2 * i + 1]))
            }
        }
        for i in 0..2 {
            let v = n(&r["buttons"][i + 6]);
            self.peak[i] = self.peak[i].max(v);
            if v <= 0.1 && self.peak[i] > 0.1 {
                self.release[i] = Some(v)
            }
        }
        self.touched |= r["touches"]
            .as_array()
            .is_some_and(|a| a.iter().any(Value::is_object));
        self.moved |= r["gyro"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| n(v).abs() > 20.));
    }
}
#[derive(Debug)]
pub(super) struct Live {
    pub(super) key: String,
    pad: Pad,
    pub(super) reading: bool,
    reading_data: Value,
    stats: Measurements,
    holding: Option<Duration>,
    status: &'static str,
    pub(super) effect: &'static str,
    pub(super) seq: u64,
    light: usize,
    players: usize,
    tried_light: bool,
    tried_trigger: bool,
    grips: [bool; 2],
}
impl Live {
    pub(super) fn new(pad: Pad) -> Self {
        Self {
            key: pad.key.clone(),
            pad,
            reading: false,
            reading_data: Value::Null,
            stats: Measurements::default(),
            holding: None,
            status: later("Waiting for input"),
            effect: "off",
            seq: 0,
            light: 0,
            players: 1,
            tried_light: false,
            tried_trigger: false,
            grips: [false; 2],
        }
    }
    pub(super) fn request(&self) -> Value {
        feature(
            &self.pad.host,
            &format!(
                "{PADS}/{}/test",
                self.pad.data["id"].as_str().unwrap_or_default()
            ),
        )
    }
    /// A live pad of this device: its own B is under test.
    pub(super) fn here(&self) -> bool {
        self.pad.host == "local" && self.status == later("Live")
    }
    pub(super) fn send(&self, body: Value) -> Task<Message> {
        let mut req = self.request();
        req["method"] = json!("POST");
        req["body"] = body;
        Task::perform(bridge::call("feature", req), |_| msg(Event::Sent))
    }
    pub(super) fn sample(&mut self, result: Result<Value, Value>, now: Duration) -> bool {
        self.reading = false;
        let down = match result {
            Ok(r) if r["state"] == "live" => {
                self.status = later("Live");
                self.stats.record(&r);
                self.reading_data = r;
                n(&self.reading_data["buttons"][1]) > 0.5
            }
            Err(e) if e["code"] == "in-game" => {
                self.status = later("In a game");
                false
            }
            _ => {
                self.status = later("Waiting for input");
                false
            }
        };
        if !down {
            self.holding = None;
            return false;
        }
        now.saturating_sub(*self.holding.get_or_insert(now)) >= Duration::from_secs(2)
    }
    pub(super) fn pulse(&mut self, id: u64, index: usize, step: usize) -> Task<Message> {
        self.grips = [false; 2];
        let Some([lo, hi, ms]) = PATTERNS[index].get(step).copied() else {
            return Task::none();
        };
        self.grips = [lo > 0, hi > 0];
        let seq = self.seq;
        Task::batch([
            self.send(json!({"rumble":[lo,hi,ms]})),
            Task::perform(tokio_wait(ms), move |_| {
                msg(Event::Pulse(id, seq, index, step + 1))
            }),
        ])
    }
    pub(super) fn press(&mut self, id: u64, key: &str) -> Task<Message> {
        if key == RESET {
            self.stats = Measurements::default();
            return Task::none();
        }
        let Some((kind, i)) = key
            .rsplit_once(':')
            .and_then(|(k, v)| Some((k, v.parse::<usize>().ok()?)))
        else {
            return Task::none();
        };
        match kind {
            "devices:rumble" if i < 4 => {
                self.seq += 1;
                self.pulse(id, i, 0)
            }
            "devices:light" if i < 5 => {
                self.light = i;
                self.tried_light = true;
                self.send(json!({"light":bytes(LIGHTS[i])}))
            }
            "devices:players" if i < 5 => {
                self.players = i;
                self.tried_light = true;
                self.send(json!({"players":i}))
            }
            "devices:trigger" if i < 4 => {
                self.effect = EFFECTS[i];
                self.tried_trigger |= i != 0;
                self.send(json!({"trigger":self.effect}))
            }
            _ => Task::none(),
        }
    }
    fn controls(&self) -> Vec<(&'static str, &'static str, Vec<&'static str>)> {
        let m = self.pad.model();
        let mut rows = vec![(
            later("Rumble"),
            "rumble",
            vec![tr("Heavy"), tr("Light"), tr("Burst"), tr("Pulse")],
        )];
        if m["light"] == true {
            rows.push((
                later("Light bar"),
                "light",
                vec![tr("Blue"), tr("Red"), tr("Green"), tr("Pink"), tr("Off")],
            ))
        }
        if m["players"] == true {
            rows.push((
                later("Player lights"),
                "players",
                vec![tr("Off"), "1", "2", "3", "4"],
            ))
        }
        if m["adaptive"] == true {
            rows.push((
                later("Adaptive triggers"),
                "trigger",
                vec![tr("Off"), tr("Resistance"), tr("Trigger"), tr("Vibrate")],
            ))
        }
        rows
    }
    pub(super) fn layout(&self, app: &App) -> Vec<(String, Rect, &'static str)> {
        let window = app.window_size.width;
        let reset = ui::button::width(tr("Reset"), false, Look::Secondary);
        let header = tokens::TITLE_NORMAL_LINE + tokens::FIELD_LINE;
        let mut out = vec![(
            RESET.into(),
            Rect::new(
                window - tokens::gutter(window) - reset,
                TOP + tokens::BUTTON_PLAIN_HEIGHT
                    + tokens::SPACE_4
                    + (header - tokens::BUTTON_HEIGHT) / 2.,
                reset,
                tokens::BUTTON_HEIGHT,
            ),
            "reset",
        )];
        for (_, k, labels) in &self.controls() {
            for j in 0..labels.len() {
                // The test stays left to right in a mirrored window, which counts from the right.
                let x = 640. + 100. * j as f32;
                out.push((
                    format!("devices:{k}:{j}"),
                    Rect::new(
                        if app.rtl() { window - x - 96. } else { x },
                        TOP + samples_height(self)
                            + match *k {
                                "rumble" => 86.,
                                "light" => 259.,
                                "players" => 398.,
                                _ => 479.,
                            },
                        96.,
                        tokens::BUTTON_HEIGHT,
                    ),
                    if *k == "players" { "players-lights" } else { k },
                ));
            }
        }
        out
    }
    pub(super) fn view<'a>(&'a self, app: &'a App, p: Palette) -> Element<'a, Message> {
        let m = self.pad.model();
        let labels = m["labels"].as_array().unwrap();
        let total = self.stats.tested[..labels.len()]
            .iter()
            .filter(|b| **b)
            .count();
        let mut header = row![
            column![
                text(self.pad.title())
                    .size(tokens::TYPE_28)
                    .font(tokens::face(750))
                    .line_height(iced::Pixels(tokens::TITLE_NORMAL_LINE)),
                text(self.pad.data["name"].as_str().unwrap_or_default())
                    .size(tokens::TYPE_14)
                    .line_height(iced::Pixels(tokens::FIELD_LINE))
                    .color(p.muted)
            ],
            Space::new().width(Length::Fill)
        ]
        .spacing(tokens::SPACE_4)
        .align_y(iced::Alignment::Center);
        if self.holding.is_some() {
            header = header.push(text(tr("Hold B to leave")).color(p.warn))
        }
        let button = |key: &str, label: &str, selected| {
            hot(
                ui::button::plain(label.into(), None, selected, lit(app, key), p, press(key)),
                key,
            )
        };
        let header = header.push(button(RESET, tr("Reset"), false));
        let grid_width = ui::page::width(app.window_size.width);
        let panel_width = (grid_width - 2. * tokens::SPACE_3) * 1.9 / 3.9;
        let drawing_width = if app.window_size.width > 1180. {
            panel_width
        } else {
            grid_width
        };
        let drawing_width = (drawing_width - 2. * (tokens::SPACE_4 + tokens::LINE)).clamp(1., 520.);
        let labels_per_row = ((drawing_width + tokens::SPACE_1)
            / (tokens::SPACE_10 + tokens::SPACE_1))
            .floor()
            .max(1.) as usize;
        let mut main = column![
            row![
                status_chip(self.pad.connection(), p.muted, p),
                status_chip(&self.pad.battery(), p.muted, p),
                status_chip(&self.pad.location, p.muted, p),
                Space::new().width(Length::Fill),
                status_chip(
                    tr(self.status),
                    if self.status == later("Live") {
                        p.ok
                    } else {
                        p.muted
                    },
                    p
                )
            ]
            .spacing(tokens::SPACE_2),
            container(ui::motion::baseline(
                art::draw(
                    m,
                    &self.reading_data,
                    drawing_width,
                    Some(LIGHTS[self.light]),
                    Some(&self.stats.tested),
                    p
                ),
                tokens::LINE
            ))
            .center(Length::Fill),
            row![
                text(tr("Buttons pressed"))
                    .size(tokens::TYPE_14)
                    .color(p.muted)
                    .line_height(iced::Pixels(tokens::FIELD_LINE)),
                Space::new().width(Length::Fill),
                text(format!("{total} / {}", labels.len()))
                    .size(tokens::TYPE_14)
                    .font(tokens::face(650))
            ]
        ]
        .spacing(tokens::SPACE_2);
        let mut checklist_rows = column![].spacing(tokens::SPACE_1);
        for (row_id, chunk) in labels.chunks(labels_per_row).enumerate() {
            let mut checklist = row![].spacing(tokens::SPACE_1);
            for (i, label) in chunk.iter().enumerate() {
                let i = row_id * labels_per_row + i;
                let color = if n(&self.reading_data["buttons"][i]) > 0.5 {
                    p.accent
                } else if self.stats.tested[i] {
                    p.ok
                } else {
                    p.line
                };
                let bar = container(Space::new())
                    .height(tokens::JOB_BAR_HEIGHT)
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(color.into()),
                        border: Border {
                            radius: tokens::RADIUS_ROUND.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                checklist = checklist.push(
                    column![
                        bar,
                        text(label.as_str().unwrap())
                            .size(tokens::TYPE_11)
                            .line_height(iced::Pixels(tokens::TYPE_16 - tokens::LINE))
                            .font(if self.stats.tested[i] {
                                tokens::FONT_BOLD
                            } else {
                                tokens::FONT
                            })
                            .color(if self.stats.tested[i] { p.fg } else { p.muted })
                    ]
                    .spacing(tokens::SPACE_1)
                    .align_x(iced::Alignment::Center)
                    .width(Length::Fill),
                );
            }
            for _ in chunk.len()..labels_per_row {
                checklist = checklist.push(Space::new().width(Length::Fill))
            }
            checklist_rows = checklist_rows.push(checklist);
        }
        main = main.push(checklist_rows);
        let reading = &self.reading_data;
        let len = reading["buttons"]
            .as_array()
            .map_or(17, |v| v.len().min(23));
        let mut rumble = column![plots::grips(p, self.grips)].spacing(tokens::SPACE_3);
        let stick_tag = if self
            .stats
            .sticks
            .iter()
            .any(|s| s.drift.is_some_and(|v| v > 0.08))
        {
            (tr("Possible drift"), p.warn)
        } else if self
            .stats
            .sticks
            .iter()
            .any(|s| s.drift.is_some() || s.circularity().is_some())
        {
            (tr("Centred"), p.ok)
        } else {
            (tr("Not tested"), p.muted)
        };
        let trigger_tag = if self.stats.peak.iter().any(|v| *v > 0.1 && *v < 0.98) {
            (tr("Stops short of 100%"), p.warn)
        } else if self.stats.peak.iter().any(|v| *v > 0.1) {
            (tr("Full travel"), p.ok)
        } else {
            (tr("Not tested"), p.muted)
        };
        let mut extra = row![].spacing(tokens::SPACE_3);
        if m["gyro"] == true {
            let touch = m["touchpad"] == true;
            let tag = if (!touch || self.stats.touched) && self.stats.moved {
                (tr("Tested"), p.ok)
            } else {
                (tr("Not tested"), p.muted)
            };
            extra = extra.push(tagged(
                if touch {
                    later("Touchpad and motion")
                } else {
                    later("Motion")
                },
                plots::motion(reading, touch, p),
                368.,
                p,
                Some(tag),
            ));
        }
        let mut lights = column![].spacing(tokens::SPACE_3);
        for (title, k, labels) in self.controls() {
            let mut controls = column![].spacing(tokens::SPACE_2);
            for (j, chunk) in labels
                .chunks(if k == "players" { 5 } else { 3 })
                .enumerate()
            {
                let mut buttons = row![].spacing(tokens::SPACE_2);
                for (i, label) in chunk.iter().enumerate() {
                    let i = i + j * 3;
                    let selected = match k {
                        "light" => i == self.light,
                        "players" => i == self.players,
                        "trigger" => EFFECTS[i] == self.effect,
                        _ => false,
                    };
                    let key = format!("devices:{k}:{i}");
                    let choice = if k == "light" {
                        let width = [87., 84., 98., 87., 80.][i];
                        let swatch = tokens::swatch(LIGHTS[i]).unwrap_or(iced::Color::TRANSPARENT);
                        let dot =
                            container(Space::new())
                                .center(tokens::SPACE_2)
                                .style(move |_| container::Style {
                                    background: Some(swatch.into()),
                                    border: Border {
                                        radius: tokens::RADIUS_ROUND.into(),
                                        width: tokens::LINE,
                                        color: p.line,
                                    },
                                    ..Default::default()
                                });
                        let content = row![
                            dot,
                            text(*label).size(tokens::TYPE_14).font(tokens::FONT_BOLD)
                        ]
                        .spacing(tokens::SPACE_3)
                        .align_y(iced::Alignment::Center);
                        let b = crate::accessibility::button(
                            container(content)
                                .center_x(width)
                                .center_y(tokens::BUTTON_HEIGHT),
                        )
                        .padding(0)
                        .on_press(press(&key))
                        .style(move |_, _| iced::widget::button::Style {
                            background: Some(if selected { p.accent } else { p.raised }.into()),
                            border: Border {
                                radius: tokens::RADIUS_CONTROL.into(),
                                ..Default::default()
                            },
                            text_color: if selected { p.on_accent } else { p.fg },
                            ..Default::default()
                        });
                        hot(
                            ui::motion::animate(
                                b,
                                ui::motion::Effect::Shaped(tokens::RADIUS_CONTROL, selected),
                                lit(app, &key),
                                true,
                                tokens::SECONDARY_HOVER,
                            ),
                            &key,
                        )
                    } else {
                        button(&key, label, selected)
                    };
                    buttons = buttons.push(choice);
                }
                controls = controls.push(buttons);
            }
            match k {
                "rumble" => rumble = rumble.push(controls),
                "trigger" => {
                    extra = extra.push(tagged(
                        title,
                        controls.into(),
                        368.,
                        p,
                        Some(if self.tried_trigger {
                            (tr("Tested"), p.ok)
                        } else {
                            (tr("Not tested"), p.muted)
                        }),
                    ));
                }
                _ => lights = lights.push(line(tr(title).into(), p.muted)).push(controls),
            }
            if k == "players" || k == "light" && m["players"] != true {
                extra = extra.push(tagged(
                    later("Lights"),
                    std::mem::replace(&mut lights, column![]).into(),
                    368.,
                    p,
                    Some(if self.tried_light {
                        (tr("Tested"), p.ok)
                    } else {
                        (tr("Not tested"), p.muted)
                    }),
                ));
            }
        }
        let top = 303.;
        let bottom = if len > 18 { 365. } else { 324. };
        let main = panel("", main.into(), top + bottom + tokens::SPACE_3, p);
        let right = column![
            row![
                tagged(
                    later("Sticks"),
                    plots::sticks(self, p),
                    top,
                    p,
                    Some(stick_tag)
                ),
                tagged(
                    later("Triggers"),
                    plots::triggers(self, p),
                    top,
                    p,
                    Some(trigger_tag)
                )
            ]
            .spacing(tokens::SPACE_3),
            row![
                tagged(
                    RAW,
                    plots::raw(reading, len, p),
                    bottom,
                    p,
                    Some((&tr_with("{n} buttons · 4 axes", &[("n", &len)]), p.muted))
                ),
                panel(later("Rumble"), rumble.into(), bottom, p)
            ]
            .spacing(tokens::SPACE_3)
        ]
        .spacing(tokens::SPACE_3);
        let grid: Element<Message> = if app.window_size.width > 1180. {
            row![
                container(main).width(panel_width),
                container(right).width(Length::Fill)
            ]
            .spacing(tokens::SPACE_3)
            .into()
        } else {
            column![main, right].spacing(tokens::SPACE_3).into()
        };
        let back = app.route.section.title(app.language);
        let head = column![ui::button::back(back, p, press(BACK)), header]
            .spacing(tokens::SPACE_4)
            .padding(iced::Padding::ZERO.bottom(tokens::SPACE_4));
        // It draws a real object: its left stays left in every language.
        let test = ui::mirror::mirror(column![grid, extra].spacing(tokens::SPACE_3), app.rtl());
        let window = app.window_size.width;
        ui::page::body(head.into(), vec![test], tokens::SPACE_4, window)
    }
}
fn samples_height(l: &Live) -> f32 {
    if l.reading_data["buttons"]
        .as_array()
        .is_some_and(|v| v.len() > 18)
    {
        680.
    } else {
        639.
    }
}
fn status_chip<'a>(word: &str, ink: iced::Color, p: Palette) -> Element<'a, Message> {
    container(
        text(word.to_owned())
            .size(tokens::TYPE_16)
            .font(tokens::FONT_BOLD)
            .color(ink),
    )
    .padding([0., tokens::SPACE_2 + tokens::LINE])
    .center_y(tokens::TYPE_28)
    .style(move |_| container::Style {
        background: Some(
            if ink == p.muted {
                p.raised
            } else {
                ink.scale_alpha(0.14)
            }
            .into(),
        ),
        border: Border {
            radius: tokens::RADIUS_ROUND.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}
fn panel<'a>(
    title: &'static str,
    body: Element<'a, Message>,
    height: f32,
    p: Palette,
) -> Element<'a, Message> {
    tagged(title, body, height, p, None)
}
/// A box under its `title`, which is in English here.
fn tagged<'a>(
    title: &'static str,
    body: Element<'a, Message>,
    height: f32,
    p: Palette,
    tag: Option<(&str, iced::Color)>,
) -> Element<'a, Message> {
    let mut parts = column![].spacing(tokens::SPACE_3);
    if !title.is_empty() {
        let badge = tag.map(|(word, ink)| {
            if title == RAW {
                line(word.into(), ink)
            } else {
                status_chip(word, ink, p)
            }
        });
        parts = parts.push(
            container(row![
                ui::page::section_header(tr(title).into(), None, None, p),
                container(badge.unwrap_or_else(|| Space::new().into()))
                    .center_y(tokens::BUTTON_HEIGHT)
            ])
            .height(tokens::BUTTON_HEIGHT),
        )
    }
    container(parts.push(body))
        .height(height)
        .width(Length::Fill)
        .padding(tokens::SPACE_4 + tokens::LINE)
        .style(move |_| plain(p))
        .into()
}
async fn tokio_wait(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peaks_release_checklist_and_motion_are_sticky() {
        let mut t = Measurements::default();
        t.record(&json!({"buttons":[1,0.5,0,0,0,0,0.8],"touches":[null,{"x":0}],"gyro":[-21]}));
        t.record(&json!({"buttons":[0,0,0,0,0,0,0.01]}));
        assert!(t.tested[0] && !t.tested[1] && t.touched && t.moved);
        assert_eq!(t.peak[0], 0.8);
        assert_eq!(t.release[0], Some(0.01));
    }
    #[test]
    fn drift_circle_and_trail() {
        let mut s = Stick::default();
        s.record(0.1, 0.);
        s.record(0.1, 0.);
        assert_eq!(s.trail.len(), 1);
        assert!(s.circularity().is_none());
        for i in 0..360 {
            let a = (i as f64).to_radians();
            s.record(a.cos(), a.sin());
        }
        assert_eq!(s.drift, Some(0.1));
        assert_eq!(s.trail.len(), 240);
        assert!(s.circularity().unwrap() < 1e-6);
    }
    #[test]
    fn light_bytes() {
        assert_eq!(bytes("#ff00Ac"), [255, 0, 172]);
        assert_eq!(bytes("off"), [0; 3]);
        assert_eq!(bytes("#xx"), [0; 3]);
    }
}
