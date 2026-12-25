//! A page editor keeps incomplete input in the client. Only validated values
//! go into the section's pending changes and its next revisioned page.set.
use super::*;
use crate::i18n::{tr, tr_with};
pub const FIELD: &str = "extension-field:";
pub const CONTROL: &str = "settings:edit:";
#[derive(Clone, Default)]
pub struct Editor {
    pub key: String,
    pub spec: Value,
    pub value: Value,
    pub input: String,
    pub error: Option<String>,
    drag_option: Option<usize>,
    held_value: Option<Value>,
    // Keep the slider positions even when RGB loses hue at zero saturation.
    channels: [f64; 3],
}
#[derive(Clone, PartialEq)]
pub enum Action {
    Select(usize),
    Tick(usize, i64),
    Enter(usize, String),
    Add,
    Remove(usize),
    Move(usize, usize),
    BeginOption(usize),
    DropOption(usize),
    StepOption(usize, isize),
    CancelOption,
    HoldOption(usize),
    MoveHeld(usize, isize),
    PlaceHeld,
    Done,
    Pick(usize),
    Reset,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    None,
    Write(Value),
    Focus(String),
    Pick(usize),
    Close,
}
pub fn indices(key: &str) -> Option<(usize, usize)> {
    let (a, b) = key.strip_prefix(FIELD)?.split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}
pub fn value(item: &Value) -> Value {
    let v = item.get("value").unwrap_or(&item["default"]);
    if v == "" && item["nullable"] == true {
        Value::Null
    } else {
        v.clone()
    }
}
pub fn label(item: &Value) -> String {
    let v = value(item);
    if v.is_null() {
        return item["null_label"].as_str().unwrap_or(tr("Not set")).into();
    }
    let mut options = item["options"].as_array().into_iter().flatten();
    if let Some(name) = options.find_map(|o| (o["value"] == v).then(|| o["label"].as_str())?) {
        return name.into();
    }
    let unit = text(&item["unit"]);
    match item["kind"].as_str() {
        Some("range") => format!("{}–{}{unit}", v[0], v[1]),
        Some("list" | "multi" | "toggle_list") => {
            let n = v.as_array().map_or(0, Vec::len);
            crate::i18n::count(n, "1 item", "{n} items")
        }
        Some("secret") => tr("Set").into(),
        Some("info") => text(&item["text"]),
        _ => v
            .as_str()
            .map_or_else(|| format!("{v}{unit}"), str::to_owned),
    }
}
fn hsv(hex: &str) -> [f64; 3] {
    let rgb = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default();
    let [r, g, b] = [16, 8, 0].map(|shift| ((rgb >> shift) & 255u32) as f64 / 255.);
    let high = r.max(g).max(b);
    let delta = high - r.min(g).min(b);
    let h = if delta == 0. {
        0.
    } else if high == r {
        ((g - b) / delta).rem_euclid(6.)
    } else if high == g {
        (b - r) / delta + 2.
    } else {
        (r - g) / delta + 4.
    };
    [
        h * 60.,
        if high == 0. { 0. } else { 100. * delta / high },
        high * 100.,
    ]
}
pub(crate) fn rgb([h, s, v]: [f64; 3]) -> String {
    let channel = |n: f64| {
        let k = (n + h / 60.).rem_euclid(6.);
        (255. * v / 100. * (1. - s / 100. * k.min(4. - k).clamp(0., 1.))).round() as u8
    };
    format!("#{:02x}{:02x}{:02x}", channel(5.), channel(3.), channel(1.))
}
fn binding(v: &str) -> bool {
    v.split_once('=')
        .is_some_and(|(a, b)| !a.trim().is_empty() && !b.trim().is_empty())
}
impl Editor {
    pub fn new(key: &str, spec: &Value) -> Self {
        let mut value = value(spec);
        if value.is_null()
            && matches!(
                spec["kind"].as_str(),
                Some("list" | "multi" | "toggle_list")
            )
        {
            value = json!([]);
        }
        let input = match &value {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => String::new(),
        };
        Self {
            channels: if spec["kind"] == "colour" {
                value.as_str().map(hsv).unwrap_or([220., 100., 100.])
            } else {
                [0.; 3]
            },
            key: key.into(),
            spec: spec.clone(),
            value,
            input,
            error: None,
            drag_option: None,
            held_value: None,
        }
    }
    pub fn kind(&self) -> &str {
        self.spec["kind"].as_str().unwrap_or_default()
    }
    pub fn bounds(&self) -> (i64, i64) {
        let min = self.spec["min"].as_i64().unwrap_or_default();
        let max = self.spec["max"].as_i64().unwrap_or(100).max(min);
        (min, max)
    }
    pub fn options(&self) -> Vec<(Value, String)> {
        let mut opts = Vec::new();
        if self.kind() == "colour" && self.spec["nullable"] == true {
            opts.push((
                Value::Null,
                self.spec["null_label"]
                    .as_str()
                    .unwrap_or(tr("Game default"))
                    .into(),
            ));
        }
        let prop = match self.kind() {
            "colour" => "palette",
            "toggle_list" => "entries",
            _ => "options",
        };
        for o in items(self.spec.get(prop)) {
            if let (Some(v), Some(label)) =
                (o.get("value").or_else(|| o.get("id")), o["label"].as_str())
            {
                opts.push((v.clone(), label.into()));
            }
        }
        opts
    }
    pub fn store_orderable(&self) -> bool {
        self.key.starts_with("store:")
            && self.kind() == "toggle_list"
            && self.spec["orderable"] == true
    }

    pub fn holding_option(&self) -> bool {
        self.held_value.is_some()
    }

    fn order_options(&mut self, from: usize, to: usize) -> Effect {
        let Some(entries) = self.spec["entries"].as_array_mut() else {
            return Effect::None;
        };
        if from >= entries.len() || to >= entries.len() || from == to {
            return Effect::None;
        }
        let entry = entries.remove(from);
        entries.insert(to, entry);
        let next = Value::Array(
            entries
                .iter()
                .filter_map(|entry| {
                    let id = entry.get("id")?;
                    self.value.as_array()?.contains(id).then(|| id.clone())
                })
                .collect(),
        );
        if self.value == next {
            return Effect::Focus(format!("option:{to}"));
        }
        self.value = next;
        self.changed()
    }

    pub fn components(&self) -> [f64; 3] {
        self.channels
    }
    pub fn selected(&self) -> usize {
        self.options()
            .iter()
            .position(|o| o.0 == self.value)
            .unwrap_or_default()
    }
    pub fn controls(&self) -> Vec<Vec<String>> {
        let opt = || {
            self.options()
                .iter()
                .enumerate()
                .map(|(i, _)| format!("option:{i}"))
                .collect::<Vec<_>>()
        };
        let mut rows = match self.kind() {
            "colour" => vec![
                opt(),
                vec!["tick:0".into()],
                vec!["tick:1".into()],
                vec!["tick:2".into()],
                vec!["input:0".into()],
            ],
            "range" => vec![vec!["tick:0".into()], vec!["tick:1".into()]],
            "slider" => vec![vec!["tick:0".into()]],
            "toggle_list" if self.spec["orderable"] == true => {
                let options = self.options();
                let selected = self.value.as_array().map(Vec::as_slice).unwrap_or_default();
                opt()
                    .into_iter()
                    .enumerate()
                    .map(|(i, key)| {
                        let mut row = vec![key];
                        if let Some(at) = selected.iter().position(|val| *val == options[i].0) {
                            if at > 0 {
                                row.push(format!("up:{at}"));
                            }
                            if at + 1 < selected.len() {
                                row.push(format!("down:{at}"));
                            }
                        }
                        row
                    })
                    .collect()
            }
            "choice" | "multi" | "toggle_list" => opt().into_iter().map(|s| vec![s]).collect(),
            "path" => vec![vec!["pick:0".into()]],
            "list" => {
                let mut lines = vec![];
                let len = self.value.as_array().map_or(0, Vec::len);
                for i in 0..len {
                    let mut row = vec![format!("input:{i}")];
                    if self.spec["entry"] == "path" {
                        row.push(format!("pick:{i}"));
                    }
                    if i > 0 {
                        row.push(format!("up:{i}"));
                    }
                    if i + 1 < len {
                        row.push(format!("down:{i}"));
                    }
                    row.push(format!("remove:{i}"));
                    lines.push(row);
                }
                if (len as u64) < self.spec["max_items"].as_u64().unwrap_or(u64::MAX) {
                    lines.push(vec!["add".into()]);
                }
                lines
            }
            _ => vec![vec!["input:0".into()]],
        };
        rows.retain(|r| !r.is_empty());
        if self.kind() == "multi" || self.kind() == "toggle_list" {
            rows.push(vec!["done".into()]);
        }
        if self.spec["nullable"] == true && self.kind() != "colour" {
            rows.push(vec!["reset".into()]);
        }
        rows
    }
    fn reject(&mut self, message: &str) -> Effect {
        self.error = Some(message.into());
        Effect::None
    }
    fn changed(&mut self) -> Effect {
        if self.kind() == "list"
            && self.spec["entry"] == "binding"
            && self
                .value
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| !binding(item.as_str().unwrap_or_default()))
        {
            return self.reject(tr("Use Control=Input"));
        }
        Effect::Write(self.value.clone())
    }
    pub fn apply(&mut self, action: Action) -> Effect {
        let submitting = matches!(action, Action::Done);
        self.error = None;
        let (min, max) = self.bounds();
        let kind = self.kind().to_owned();
        match action {
            Action::Reset if self.spec["nullable"] == true => {
                self.value = Value::Null;
                self.input.clear();
            }
            Action::Reset => return Effect::None,
            Action::Pick(i) => return Effect::Pick(i),
            Action::BeginOption(i) if self.store_orderable() => {
                self.drag_option = Some(i);
                return Effect::Focus(format!("option:{i}"));
            }
            Action::DropOption(i) if self.store_orderable() => {
                return match self.drag_option.take() {
                    Some(from) if from == i => self.apply(Action::Select(i)),
                    Some(from) => self.order_options(from, i),
                    None => Effect::None,
                };
            }
            Action::StepOption(i, delta) if self.store_orderable() => {
                return i
                    .checked_add_signed(delta)
                    .map_or(Effect::None, |to| self.order_options(i, to));
            }
            Action::HoldOption(i) if self.store_orderable() && i < self.options().len() => {
                if self.held_value.is_none() {
                    self.held_value = Some(self.value.clone());
                }
                return Effect::Focus(format!("option:{i}"));
            }
            Action::MoveHeld(i, delta) if self.holding_option() => {
                let Some(to) = i
                    .checked_add_signed(delta)
                    .filter(|&to| to < self.options().len())
                else {
                    return Effect::None;
                };
                self.order_options(i, to);
                return Effect::Focus(format!("option:{to}"));
            }
            Action::PlaceHeld => {
                return if self
                    .held_value
                    .take()
                    .is_some_and(|before| before != self.value)
                {
                    self.changed()
                } else {
                    Effect::None
                };
            }
            Action::HoldOption(_) | Action::MoveHeld(..) => return Effect::None,
            Action::CancelOption => {
                self.drag_option = None;
                return Effect::None;
            }
            Action::BeginOption(_) | Action::DropOption(_) | Action::StepOption(..) => {
                return Effect::None;
            }
            Action::Select(i) => {
                let Some((v, _)) = self.options().get(i).cloned() else {
                    return Effect::None;
                };
                if matches!(kind.as_str(), "multi" | "toggle_list") {
                    let Some(list) = self.value.as_array_mut() else {
                        return Effect::None;
                    };
                    if let Some(pos) = list.iter().position(|val| *val == v) {
                        list.remove(pos);
                    } else if (list.len() as u64)
                        < self.spec["max_items"].as_u64().unwrap_or(u64::MAX)
                    {
                        list.push(v);
                    } else {
                        return self.reject(tr("Too many choices"));
                    }
                    if self.key.starts_with("store:") && kind == "toggle_list" {
                        let on = self.value.as_array().unwrap();
                        self.value = Value::Array(
                            self.options()
                                .into_iter()
                                .filter_map(|(id, _)| on.contains(&id).then_some(id))
                                .collect(),
                        );
                        return self.changed();
                    }
                    return Effect::None;
                }
                if kind == "colour"
                    && let Some(hex) = v.as_str()
                {
                    self.channels = hsv(hex);
                }
                self.value = v;
                self.input = text(&self.value);
            }
            Action::Tick(i, d) => match kind.as_str() {
                "colour" if i < 3 => {
                    let mut components = self.components();
                    components[i] =
                        (components[i] + d as f64 * 5.).clamp(0., if i == 0 { 360. } else { 100. });
                    self.channels = components;
                    self.input = rgb(components);
                    self.value = json!(self.input);
                }
                "range" if i <= 1 => {
                    let (Some(n), Some(other)) =
                        (self.value[i].as_i64(), self.value[1 - i].as_i64())
                    else {
                        return Effect::None;
                    };
                    let n = n.saturating_add(d).clamp(min, max);
                    self.value[i] = json!(if i == 0 { n.min(other) } else { n.max(other) });
                }
                "slider" | "number" => {
                    let n = self.value.as_i64().unwrap_or(min);
                    let step = self.spec["step"].as_i64().unwrap_or(1).max(1);
                    let stops = items(self.spec.get("stops"));
                    let next = if stops.is_empty() {
                        n.saturating_add(d.saturating_mul(step)).clamp(min, max)
                    } else {
                        let values = stops.iter().filter_map(|s| s["value"].as_i64());
                        if d > 0 {
                            values.filter(|x| *x > n).min()
                        } else {
                            values.filter(|x| *x < n).max()
                        }
                        .unwrap_or(n)
                    };
                    self.value = json!(next);
                    self.input = next.to_string();
                }
                _ => return Effect::None,
            },
            Action::Enter(i, v) => {
                if v.chars().count() as u64 > self.spec["max_len"].as_u64().unwrap_or(u64::MAX) {
                    return self.reject(tr("Too long"));
                }
                if kind == "list" {
                    let Some(entry) = self.value.get_mut(i) else {
                        return Effect::None;
                    };
                    *entry = json!(v);
                } else {
                    self.input = v.clone();
                    self.value = match kind.as_str() {
                        "colour"
                            if v.len() != 7
                                || !v.starts_with('#')
                                || !v[1..].bytes().all(|b| b.is_ascii_hexdigit()) =>
                        {
                            return self.reject(tr("Use #RRGGBB"));
                        }
                        "colour" => {
                            self.channels = hsv(&v);
                            json!(v.to_ascii_lowercase())
                        }
                        "number" => match v.parse::<i64>() {
                            Ok(n)
                                if self.spec["min"].as_i64().is_none_or(|x| x <= n)
                                    && self.spec["max"].as_i64().is_none_or(|x| x >= n) =>
                            {
                                json!(n)
                            }
                            _ => {
                                return self.reject(&tr_with(
                                    "Use {min} to {max}",
                                    &[("min", &min), ("max", &max)],
                                ));
                            }
                        },
                        "text" if self.spec["format"] == "binding" && !binding(&v) => {
                            return self.reject(tr("Use Control=Input"));
                        }
                        _ => json!(v),
                    }
                }
            }
            Action::Add => {
                let Some(list) = self.value.as_array_mut() else {
                    return Effect::None;
                };
                let n = list.len();
                if (n as u64) >= self.spec["max_items"].as_u64().unwrap_or(u64::MAX) {
                    return Effect::None;
                }
                list.push(json!(""));
                return Effect::Focus(format!("input:{n}"));
            }
            Action::Move(from, to) if self.store_orderable() => {
                let options = self.options();
                let ids = self.value.as_array().map(Vec::as_slice).unwrap_or_default();
                let locate = |at| {
                    ids.get(at)
                        .and_then(|id| options.iter().position(|o| &o.0 == id))
                };
                return match (locate(from), locate(to)) {
                    (Some(from), Some(to)) => self.order_options(from, to),
                    _ => Effect::None,
                };
            }
            Action::Move(from, to) => {
                let Some(list) = self.value.as_array_mut() else {
                    return Effect::None;
                };
                if from >= list.len() || to >= list.len() {
                    return Effect::None;
                }
                let entry = list.remove(from);
                list.insert(to, entry);
            }
            Action::Remove(i) => {
                let Some(list) = self.value.as_array_mut() else {
                    return Effect::None;
                };
                if i >= list.len() {
                    return Effect::None;
                }
                list.remove(i);
            }
            Action::Done => {
                if self.value.as_array().is_some_and(|l| {
                    (l.len() as u64) < self.spec["min_items"].as_u64().unwrap_or(0)
                }) {
                    return self.reject(tr("Choose more items"));
                }
                if !matches!(kind.as_str(), "multi" | "toggle_list" | "secret") {
                    return Effect::Close;
                }
            }
        }
        if kind == "secret" && !submitting {
            return Effect::None;
        }
        self.changed()
    }
}
#[test]
fn hue_range_and_binding_edits_match_the_controller_journey() {
    let mut e = Editor::new(
        "colour",
        &json!({"kind":"colour","nullable":true,"palette":[{"value":"#ff0000","label":"Red"}]}),
    );
    assert_eq!(e.apply(Action::Select(1)), Effect::Write(json!("#ff0000")));
    assert_eq!(e.apply(Action::Tick(0, 1)), Effect::Write(json!("#ff1500")));
    let mut e = Editor::new("range", &json!({"kind":"range","default":[5,95]}));
    e.apply(Action::Tick(0, 1));
    e.apply(Action::Tick(1, -1));
    assert_eq!(e.value, json!([6, 94]));
    let mut e = Editor::new(
        "list",
        &json!({"kind":"list","entry":"binding","value":["Cross=Space","Circle=Escape"]}),
    );
    e.apply(Action::Move(0, 1));
    e.apply(Action::Remove(1));
    e.apply(Action::Add);
    assert_eq!(e.apply(Action::Enter(1, "Square".into())), Effect::None);
    assert_eq!(
        e.apply(Action::Enter(1, "Square=Tab".into())),
        Effect::Write(json!(["Circle=Escape", "Square=Tab"]))
    );
}

impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editor")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::mem::discriminant(self).fmt(f)
    }
}

#[test]
fn secret_waits_for_submission_and_does_not_appear_in_debug_output() {
    let mut editor = Editor::new("secret", &json!({"kind":"secret"}));
    let input = Action::Enter(0, "private-fixture".into());
    assert!(!format!("{input:?}").contains("private-fixture"));
    assert_eq!(editor.apply(input), Effect::None);
    assert!(!format!("{editor:?}").contains("private-fixture"));
    assert!(matches!(editor.apply(Action::Done), Effect::Write(_)));
}

#[test]
fn multiple_selection_preserves_draft_and_enforces_both_bounds() {
    let mut e = Editor::new(
        "multi",
        &json!({"kind":"multi","options":[{"label":"A","value":"a"},{"label":"B","value":"b"}],"min_items":1,"max_items":1}),
    );
    assert_eq!(e.apply(Action::Done), Effect::None);
    assert!(e.error.is_some());
    e.apply(Action::Select(0));
    e.apply(Action::Select(1));
    assert!(e.error.is_some());
    assert_eq!(e.apply(Action::Done), Effect::Write(json!(["a"])));
}

#[test]
fn colour_retains_hue_at_black_and_steps_in_fives() {
    let mut e = Editor::new("colour", &json!({"kind":"colour","nullable":true}));
    assert_eq!(e.components(), [220., 100., 100.]);
    e.apply(Action::Tick(2, -20));
    e.apply(Action::Tick(0, 1));
    e.apply(Action::Tick(1, -1));
    e.apply(Action::Tick(2, 1));
    assert_eq!(e.components(), [225., 95., 5.]);
    e.apply(Action::Enter(0, "#ff0000".into()));
    assert_eq!(e.components(), [0., 100., 100.]);
}

#[test]
fn store_toggle_lists_write_enabled_ids_in_drag_and_keyboard_order() {
    let mut editor = Editor::new(
        "store:fixture:example:order",
        &json!({
            "kind":"toggle_list","orderable":true,"value":["a","b"],"entries":[
                {"id":"a","label":"A"},{"id":"b","label":"B"},{"id":"c","label":"C"}
            ]
        }),
    );
    assert_eq!(
        editor.apply(Action::BeginOption(0)),
        Effect::Focus("option:0".into())
    );
    assert_eq!(
        editor.apply(Action::DropOption(1)),
        Effect::Write(json!(["b", "a"]))
    );
    assert_eq!(
        editor.apply(Action::StepOption(0, 1)),
        Effect::Write(json!(["a", "b"]))
    );
    assert_eq!(
        editor.apply(Action::Select(2)),
        Effect::Write(json!(["a", "b", "c"]))
    );
    editor.apply(Action::HoldOption(2));
    assert_eq!(
        editor.apply(Action::MoveHeld(2, -1)),
        Effect::Focus("option:1".into())
    );
    assert_eq!(
        editor.apply(Action::PlaceHeld),
        Effect::Write(json!(["a", "c", "b"]))
    );
    editor.apply(Action::BeginOption(2));
    editor.apply(Action::CancelOption);
    assert_eq!(editor.apply(Action::DropOption(0)), Effect::None);
}

#[test]
fn a_choice_is_called_by_its_label_also_as_a_default() {
    let options = json!([{"label": "Vulkan", "value": "vulkan"}]);
    let item = json!({"kind": "choice", "value": "vulkan", "options": options});
    assert_eq!(label(&item), "Vulkan");
}
