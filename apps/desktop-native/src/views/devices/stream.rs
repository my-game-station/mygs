//! Two independent targets on one device page. The client record belongs to
//! this host. A connection test and its suggestion belong to the saved host.
use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::settings::stream_options as options;
use serde_json::json;
pub(super) const TEST: &str = "devinfo:test";
pub(super) const APPLY: &str = "devinfo:apply";
const FIELD: &str = "devinfo:stream:";
const OPTION: &str = "devinfo:option:";
/// A line of the test's answer.
const REPORT: &str = "devinfo:report:";
#[derive(Default, Debug)]
pub(super) struct Stream {
    generation: u64,
    client: String,
    host: String,
    settings: Value,
    report: Value,
    supported: bool,
    testing: bool,
    applied: bool,
    saving: bool,
    error: String,
    /// The error is of the connection test: another try may mend it.
    test_failed: bool,
    choice: Option<(usize, usize)>,
}
#[derive(Debug, Clone, Copy)]
pub enum Op {
    Status,
    Get,
    Save,
    Test,
    Apply,
}
fn request(s: &Stream, op: Op, values: Value) -> Task<Message> {
    let (name, payload) = match op {
        Op::Status => ("status", json!({"hostId":s.host})),
        Op::Get => (
            "devices.stream.get",
            json!({"hostId":"local","id":s.client}),
        ),
        Op::Save => (
            "devices.stream.set",
            json!({"hostId":"local","id":s.client,"values":values}),
        ),
        Op::Apply => (
            "devices.stream.set",
            json!({"hostId":s.host,"values":values}),
        ),
        Op::Test => ("devices.connection.test", json!({"hostId":s.host})),
    };
    let generation = s.generation;
    Task::perform(bridge::call(name, payload), move |r| {
        Message::Devices(Msg::Stream(generation, op, r))
    })
}
fn supports(status: &Value) -> bool {
    status["ok"] == true
        && status["server_capabilities"]
            .as_array()
            .is_some_and(|v| v.iter().any(|s| s == "connection-test-v1"))
}
impl Stream {
    pub(super) fn start(&mut self, d: &Device) -> Task<Message> {
        *self = Self {
            generation: self.generation + 1,
            ..Default::default()
        };
        let mut tasks = vec![];
        if d.can_play && !d.client_id.is_empty() && !devices::owns_stream_settings(d.device_type) {
            self.client.clone_from(&d.client_id);
            tasks.push(request(self, Op::Get, Value::Null));
        }
        if d.can_host
            && let Some(host) = d.host_ids.first()
        {
            self.host.clone_from(host);
            tasks.push(request(self, Op::Status, Value::Null));
        }
        Task::batch(tasks)
    }
    pub(super) fn reply(&mut self, id: u64, op: Op, result: Result<Value, Value>) {
        if self.generation != id {
            return;
        }
        let r = result.unwrap_or_default();
        let ok = r["ok"] == true;
        if !ok && !matches!(op, Op::Status) {
            self.test_failed = matches!(op, Op::Test);
        }
        match op {
            Op::Status => self.supported = supports(&r),
            Op::Test => {
                self.testing = false;
                if ok {
                    self.report = r["report"].clone()
                } else {
                    self.error = match r["reason"].as_str() {
                        Some("stream-live") => tr("End your stream before testing the connection."),
                        Some("connection-test-busy") => {
                            tr("This host is already testing a connection.")
                        }
                        _ => tr("Could not test the connection."),
                    }
                    .into()
                }
            }
            Op::Get | Op::Save | Op::Apply => {
                self.saving = false;
                if ok {
                    if matches!(op, Op::Apply) {
                        self.applied = true
                    } else {
                        self.settings = r
                    }
                } else {
                    self.error = if matches!(op, Op::Get) {
                        tr("Could not load stream settings.")
                    } else {
                        tr("Could not save stream settings.")
                    }
                    .into()
                }
            }
        }
    }
    pub(super) fn fields(&self) -> &[Value] {
        self.settings["fields"]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }
    fn selected(&self, i: usize) -> usize {
        let field = &self.settings["fields"][i];
        let key = field["key"].as_str().unwrap_or_default();
        options(field)
            .iter()
            .position(|(v, _)| *v == self.settings["values"][key])
            .unwrap_or(0)
    }
    /// A test's answer has settings to offer.
    pub(super) fn suggests(&self) -> bool {
        self.report["suggestion"]["settings"].is_object()
    }
    /// While focus rests on the test: the last part of its answer that a pane this high shows
    /// together with the button.
    pub(super) fn answer(&self, pane: f32) -> Option<String> {
        if !self.suggests() {
            return None;
        }
        let title = tokens::SPACE_6 + tokens::SECTION_HEIGHT + tokens::SPACE_3;
        let room = pane - ui::empty::ERROR_HEIGHT - title - 2. * tokens::SPACE_2;
        let lines = summary(&self.report).len();
        let step = TEXT_LINE + tokens::SPACE_2;
        if lines as f32 * step + tokens::BUTTON_HEIGHT <= room {
            return Some(APPLY.into());
        }
        let last = ((room / step) as usize).clamp(1, lines) - 1;
        Some(format!("{REPORT}{last}"))
    }
    /// The controls with their boxes, from `y` down.
    pub(super) fn place(
        &self,
        language: Language,
        left: f32,
        width: f32,
        mut y: f32,
        out: &mut Vec<(String, Rect, &'static str)>,
    ) {
        let title = tokens::SECTION_HEIGHT + tokens::SPACE_3;
        let fields = self.fields().len();
        for i in 0..fields {
            let step = tokens::ROW_HEIGHT + tokens::SPACE_2;
            let rect = Rect::new(left, y + title + i as f32 * step, width, tokens::ROW_HEIGHT);
            out.push((format!("{FIELD}{i}"), rect, "stream"));
        }
        if let Some((_, last, _)) = out.last().filter(|_| fields > 0) {
            y = last.top + last.height + 2. * tokens::SPACE_6;
        }
        let height = tokens::BUTTON_HEIGHT;
        if self.supported {
            let wide = ui::button::width(&self.test_label(language), self.testing, Look::Secondary);
            let x = if self.retries() {
                left + width - ui::empty::ERROR_PAD - wide
            } else {
                left
            };
            let rect = Rect::new(x, y + tokens::SPACE_2, wide, height);
            out.push((TEST.into(), rect, "stream"));
        }
        if self.supported {
            y += ui::empty::ERROR_HEIGHT + tokens::SPACE_6;
        }
        if !self.error.is_empty() && !self.retries() {
            y += ui::empty::ERROR_HEIGHT + tokens::SPACE_6;
        }
        if self.suggests() {
            let lines = summary(&self.report).len() as f32;
            y += title + lines * (TEXT_LINE + tokens::SPACE_2);
            let wide = ui::button::width(self.apply_label(), false, Look::Secondary);
            out.push((APPLY.into(), Rect::new(left, y, wide, height), "stream"));
        }
    }
    /// The test failed and stands in its button's place, with the button beside it.
    fn retries(&self) -> bool {
        self.supported && self.test_failed && !self.error.is_empty()
    }
    fn test_label(&self, language: Language) -> String {
        let key = if self.testing {
            "devices.testing"
        } else {
            "devices.test"
        };
        crate::i18n::t(language, key)
    }
    fn apply_label(&self) -> &'static str {
        if self.applied {
            tr("Settings saved")
        } else {
            tr("Use these settings")
        }
    }
    pub(super) fn adjust(&mut self, key: &str, delta: i64) -> Option<Task<Message>> {
        let field = key.strip_prefix(FIELD)?.parse::<usize>().ok()?;
        if self.saving || self.choice.is_some() {
            return Some(Task::none());
        }
        let n = options(self.fields().get(field)?).len();
        let selected = self.selected(field);
        let next = (selected as i64 + delta).clamp(0, n as i64 - 1) as usize;
        if selected == next {
            return Some(Task::none());
        }
        Some(self.save(field, next))
    }
    pub(super) fn origin(&self) -> Option<String> {
        self.choice.map(|(i, _)| format!("{FIELD}{i}"))
    }
    pub(super) fn navigate(&mut self, action: &str) -> Option<Task<Message>> {
        let (i, index) = self.choice?;
        let n = options(&self.settings["fields"][i]).len();
        match action {
            "back" => self.choice = None,
            "up" | "reverse-tab" => self.choice = Some((i, index.saturating_sub(1))),
            "down" | "tab" => self.choice = Some((i, (index + 1).min(n - 1))),
            "confirm" => return Some(self.save(i, index)),
            _ => {}
        }
        Some(Task::none())
    }
    fn save(&mut self, i: usize, index: usize) -> Task<Message> {
        self.choice = None;
        if self.selected(i) == index {
            return Task::none();
        }
        let field = &self.settings["fields"][i];
        let Some(key) = field["key"].as_str() else {
            return Task::none();
        };
        let opts = options(field);
        let Some((value, _)) = opts.get(index) else {
            return Task::none();
        };
        if self.saving {
            return Task::none();
        }
        self.saving = true;
        self.error.clear();
        request(self, Op::Save, json!({(key):value}))
    }
    pub(super) fn confirm(&mut self, key: &str) -> Option<Task<Message>> {
        if key == "devinfo:choice-back" {
            self.choice = None;
            return Some(Task::none());
        }
        if let Some(i) = key.strip_prefix(FIELD) {
            let i = i.parse().ok()?;
            if !self.saving && i < self.fields().len() {
                self.choice = Some((i, self.selected(i)));
            }
            return Some(Task::none());
        }
        if let Some(s) = key.strip_prefix(OPTION) {
            let (i, _) = self.choice?;
            return Some(self.save(i, s.parse().ok()?));
        }
        match key {
            TEST if self.supported && !self.testing => {
                self.testing = true;
                self.applied = false;
                self.report = Value::Null;
                self.error.clear();
                Some(request(self, Op::Test, Value::Null))
            }
            APPLY if !self.saving && !self.applied && self.suggests() => {
                self.saving = true;
                self.error.clear();
                Some(request(
                    self,
                    Op::Apply,
                    self.report["suggestion"]["settings"].clone(),
                ))
            }
            _ => None,
        }
    }
}
fn display(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
}
fn summary(r: &Value) -> Vec<String> {
    let rate = &r["highest_clean_mbps"];
    let mut lines = vec![
        if rate.as_f64().unwrap_or_default() == 0. {
            tr("No clean rate").into()
        } else {
            tr_with("Highest clean rate {rate} Mbps", &[("rate", &rate)])
        },
        tr_with(
            "Jitter {ms} ms",
            &[(
                "ms",
                &format!("{:.2}", r["jitter_ms"].as_f64().unwrap_or_default()),
            )],
        ),
    ];
    for step in r["steps"].as_array().into_iter().flatten() {
        lines.push(tr_with(
            "{rate} Mbps · {loss}% loss · {jitter} ms jitter",
            &[
                ("rate", &step["rate_mbps"]),
                (
                    "loss",
                    &format!("{:.2}", step["loss_percent"].as_f64().unwrap_or_default()),
                ),
                (
                    "jitter",
                    &format!("{:.2}", step["jitter_ms"].as_f64().unwrap_or_default()),
                ),
            ],
        ))
    }
    let s = &r["suggestion"]["settings"];
    let rate = &s["streaming.bitrate"];
    lines.push(tr_with(
        "Suggested {size} · {fps} FPS · {rate} · {codec}",
        &[
            ("size", &display(&s["display.resolution"])),
            ("fps", &s["display.fps"].as_u64().unwrap_or(60)),
            (
                "rate",
                &(if rate == 0 {
                    tr("Automatic bitrate").into()
                } else {
                    format!("{rate} Mbps")
                }),
            ),
            (
                "codec",
                &(if s["streaming.video_codec"] == "hevc" {
                    "HEVC"
                } else {
                    "H.264"
                }),
            ),
        ],
    ));
    lines
}
pub(super) fn view<'a>(app: &'a App, d: &Device, p: Palette) -> Vec<Element<'a, Message>> {
    let s = &app.devices.stream;
    let mut parts = vec![];
    let mut rows = vec![];
    for (i, f) in s.fields().iter().enumerate() {
        let key = format!("{FIELD}{i}");
        let opts = options(f);
        let selected = s.selected(i);
        rows.push(hot(
            ui::field::interactive(
                f["label"].as_str().unwrap_or_default(),
                Default::default(),
                ui::field::Value::Choice(&opts[selected].1),
                lit(app, &key),
                p,
                press(&key),
                Some(&|delta| Message::Devices(Msg::StreamStep(key.clone(), delta))),
            ),
            &key,
        ));
    }
    if !rows.is_empty() {
        let vars = [("device", &*d.name)];
        let title = crate::i18n::t_with(app.language, "devices.streamingWith", &vars);
        parts.push(group(title, rows, p))
    }
    let action = |k: &str, label: String, icon, enabled: bool| {
        let press = enabled.then(|| press(k));
        let look = Look::Secondary;
        hot(
            ui::button::action(label, icon, look, lit(app, k), p, press),
            k,
        )
    };
    // What went wrong shows in the button's own place, with the button to try again.
    let test = s.supported.then(|| {
        let icon = s.testing.then_some("loader-circle");
        action(TEST, s.test_label(app.language), icon, !s.testing)
    });
    let retries = s.retries();
    if let Some(test) = test {
        parts.push(if retries {
            ui::empty::error_line(s.error.clone(), Some(test))
        } else {
            container(test).center_y(ui::empty::ERROR_HEIGHT).into()
        })
    }
    if !s.error.is_empty() && !retries {
        parts.push(ui::empty::error_line(s.error.clone(), None))
    }
    if s.suggests() {
        let mut rows = summary(&s.report)
            .into_iter()
            .enumerate()
            .map(|(i, l)| container(line(l, p.fg)).id(format!("{REPORT}{i}")).into())
            .collect::<Vec<_>>();
        let enabled = !s.saving && !s.applied;
        rows.push(action(APPLY, s.apply_label().to_owned(), None, enabled));
        parts.push(group(tr("Connection test").into(), rows, p));
    }
    parts
}

pub(super) fn popup(app: &App) -> Option<Element<'_, Message>> {
    if !on_page(app) || !app.route.modal.is_empty() || app.route.device_detail.is_none() {
        return None;
    }
    let s = &app.devices.stream;
    let (field, focus) = s.choice?;
    let row = s.origin()?;
    let (_, rect, _) = layout(app).into_iter().find(|(k, ..)| k == &row)?;
    let names = options(s.fields().get(field)?).into_iter().map(|o| o.1);
    let options = ui::choice::Options {
        options: ui::choice::options(names, Some(s.selected(field))),
        focused: Some(focus),
        fill: f32::from(app.input.mode.shows_focus()),
        palette: tokens::DARK,
    };
    Some(options.open(
        ui::choice::At::row(rect, app.devices.scroll_y),
        s.fields()[field]["label"].as_str().unwrap_or_default(),
        OPTION,
        |option, key| ui::bound(key, option),
        |i| press(&format!("{OPTION}{i}")),
        press("devinfo:choice-back"),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choosing_the_same_value_closes_the_list_and_saves_nothing() {
        let mut s = Stream {
            settings: json!({"fields":[{"kind":"switch","key":"display.hdr"}],"values":{}}),
            ..Default::default()
        };
        let _ = s.confirm("devinfo:stream:0");
        assert_eq!(s.navigate("confirm").unwrap().units(), 0);
        assert!(s.origin().is_none() && !s.saving);
    }
    #[test]
    fn older_or_unreachable_hosts_do_not_offer_test() {
        for (ok, cap, want) in [
            (true, "feature-rpc", false),
            (false, "connection-test-v1", false),
            (true, "connection-test-v1", true),
        ] {
            assert_eq!(
                supports(&json!({"ok":ok,"server_capabilities":[cap]})),
                want
            )
        }
    }
    #[test]
    fn stepping_a_field_blocks_until_the_host_confirms() {
        let mut s = Stream {
            settings: json!({"fields":[{"kind":"switch","key":"display.hdr"}],"values":{}}),
            ..Default::default()
        };
        assert_eq!(s.adjust("devinfo:stream:0", -1).unwrap().units(), 0);
        assert_eq!(s.adjust("devinfo:stream:0", 1).unwrap().units(), 1);
        assert_eq!(s.adjust("devinfo:stream:0", 1).unwrap().units(), 0);
        s.reply(0,Op::Save,Ok(json!({"ok":true,"fields":[{"kind":"switch","key":"display.hdr"}],"values":{"display.hdr":false}})));
        assert_eq!(s.selected(0), 1);
        let _ = s.confirm("devinfo:stream:0");
        let _ = s.navigate("down");
        let _ = s.navigate("back");
        assert_eq!(s.selected(0), 1);
    }
    #[test]
    fn bitrate_uses_definition_steps() {
        let labels = options(&json!({"key":"streaming.bitrate","steps":[0,5,10,360]}))
            .into_iter()
            .map(|o| o.1)
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            ["Use global", "Automatic", "5 Mbps", "10 Mbps", "360 Mbps"]
        );
        assert_eq!(options(&json!({"kind":"switch"}))[0].0, Value::Null);
    }
    #[test]
    fn live_stream_blocks_then_suggestion_applies_once() {
        let mut s = Stream {
            supported: true,
            ..Default::default()
        };
        let _ = s.confirm(TEST);
        assert!(s.confirm(TEST).is_none());
        s.reply(0, Op::Test, Ok(json!({"ok":false,"reason":"stream-live"})));
        assert_eq!(s.error, "End your stream before testing the connection.");
        let _ = s.confirm(TEST);
        s.reply(0,Op::Test,Ok(json!({"ok":true,"report":{"suggestion":{"settings":{"streaming.bitrate":0,"display.resolution":"1080p"}}}})));
        assert_eq!(
            summary(&s.report).last().unwrap(),
            "Suggested 1080p · 60 FPS · Automatic bitrate · H.264"
        );
        assert!(s.confirm(APPLY).is_some());
        s.reply(0, Op::Apply, Ok(json!({"ok":true})));
        assert!(s.confirm(APPLY).is_none());
    }
}
