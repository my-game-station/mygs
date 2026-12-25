//! LayoutEditor control values. A direction is a binding within its parent stick.
use super::*;
use crate::i18n::{tr, tr_with};

pub const DIRECTIONS: [&str; 4] = ["up", "down", "left", "right"];
fn trackpads() -> [&'static str; 6] {
    [
        tr("Default"),
        tr("Off"),
        tr("Mouse"),
        tr("Scroll"),
        tr("Left stick"),
        tr("Right stick"),
    ]
}

fn pads() -> [Value; 6] {
    [
        Value::Null,
        json!({"mode":"off"}),
        json!({"mode":"mouse","span":1200,"inertia_ms":150}),
        json!({"mode":"scroll","span":10}),
        json!({"mode":"stick","side":"left"}),
        json!({"mode":"stick","side":"right"}),
    ]
}
fn pad_index(mode: &Value) -> Option<usize> {
    pads()
        .iter()
        .position(|m| m["mode"] == mode["mode"] && m["side"] == mode["side"])
}

fn button(family: usize, bit: Option<u64>) -> String {
    buttons(family)
        .into_iter()
        .find(|(i, _)| Some(*i as u64) == bit)
        .map_or_else(
            || tr("Always").into(),
            |(_, label)| tr_with("While {button} held", &[("button", &label)]),
        )
}

fn cycle<T: PartialEq + Copy>(values: &[T], current: T, d: i32) -> T {
    let i = values.iter().position(|v| *v == current).unwrap_or(0);
    values[(i as i32 + d).rem_euclid(values.len() as i32) as usize]
}

fn directions(side: &Value, d: usize) -> Value {
    json!({"type":"stick","side":side,"direction":DIRECTIONS[d]})
}

impl Editor {
    pub fn source(&self) -> Value {
        let c = controls(self.family)[self.control].1.clone();
        if let Some(d) = self.direction {
            directions(&c["side"], d)
        } else {
            c
        }
    }
    pub fn binding_set(&self, source: &Value) -> (Option<u64>, Option<&Value>) {
        let layout = &self.layout["profile"]["layout"];
        let selected = if self.screen == Screen::Main {
            None
        } else {
            self.layer
        };
        let sets = std::iter::once((None, &layout["base"])).chain(
            layout["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| (l["hold_button"].as_u64(), &l["bindings"])),
        );
        for (held, set) in sets {
            if selected.is_some_and(|s| s != held) {
                continue;
            }
            if let Some(b) = set["bindings"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|b| same(&b["source"], source))
            {
                return (held, Some(b));
            }
        }
        (selected.flatten(), None)
    }
    pub fn change_layer(&mut self, d: i32) {
        let current = self.binding_set(&self.source()).0;
        let held = self.layout["profile"]["layout"]["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l["hold_button"].as_u64())
            .collect::<Vec<_>>();
        let choices = std::iter::once(None)
            .chain(
                buttons(self.family)
                    .into_iter()
                    .filter(|(i, _)| held.len() < 4 || held.contains(&(*i as u64)))
                    .map(|(i, _)| Some(i as u64)),
            )
            .collect::<Vec<_>>();
        self.layer = Some(cycle(&choices, current, d));
    }
    pub fn extra_summary(&self, c: &Value) -> Option<String> {
        let profile = &self.layout["profile"];
        let layout = &profile["layout"];
        Some(
            match c["type"].as_str()? {
                "analog" if layout["base"]["pointer"]["side"] == c["side"] => tr("Mouse"),
                "analog" if (0..4).any(|d| self.binding(&directions(&c["side"], d)).is_some()) => {
                    tr("Keys")
                }
                "analog" if layout["mute_controller"] == true => tr("Nothing"),
                "analog" => tr("Stick"),
                "gyro" if profile["gyro"]["mode"] == "mouse" => tr("Mouse"),
                "gyro" => tr("Motion"),
                "trackpad" => pad_index(&layout["trackpads"][c["index"].as_u64()? as usize])
                    .map_or(tr("Regions"), |i| trackpads()[i]),
                _ => return None,
            }
            .into(),
        )
    }

    pub fn fields(&self) -> Vec<(&'static str, &'static str, String)> {
        let c = self.source();
        let p = &self.layout["profile"];
        let layout = &p["layout"];
        let i = c["index"].as_u64().unwrap_or_default() as usize;
        let side = c["side"].as_str().unwrap_or_default();
        let mut out = vec![];
        let percent = |v: &Value| format!("{}%", (v.as_f64().unwrap_or_default() * 100.).round());
        match c["type"].as_str() {
            Some("analog") => {
                let stick = &p[format!("{side}_stick")];
                let pointer = &layout["base"]["pointer"];
                let mouse = pointer["side"] == side;
                out.push((
                    "use",
                    tr("Use as"),
                    if mouse { tr("Mouse") } else { tr("Stick") }.into(),
                ));
                if mouse {
                    out.push((
                        "speed",
                        tr("Speed"),
                        pointer["speed"].as_u64().unwrap_or(1500).to_string(),
                    ))
                }
                out.push(("dead_zone", tr("Dead zone"), percent(&stick["dead_zone"])));
                let curve = match stick["curve"]["power"]["exponent"].as_f64() {
                    None => tr("Linear"),
                    Some(2.) => tr("Precise"),
                    Some(0.5) => tr("Quick"),
                    _ => tr("Custom"),
                };
                out.push(("curve", tr("Curve"), curve.into()));
                for (key, name) in [("invert_x", tr("Invert X")), ("invert_y", tr("Invert Y"))] {
                    out.push((
                        key,
                        name,
                        if stick[key] == true {
                            tr("On")
                        } else {
                            tr("Off")
                        }
                        .into(),
                    ))
                }
                for (d, name) in [tr("Up"), tr("Down"), tr("Left"), tr("Right")]
                    .into_iter()
                    .enumerate()
                {
                    out.push((
                        DIRECTIONS[d],
                        name,
                        self.summary(&directions(&c["side"], d)),
                    ))
                }
            }
            Some("gyro") => {
                let mouse = p["gyro"]["mode"] == "mouse";
                out.push((
                    "gyro",
                    tr("Gyro"),
                    if mouse { tr("Mouse") } else { tr("Motion") }.into(),
                ));
                if mouse {
                    out.push((
                        "gain",
                        tr("Sensitivity"),
                        format!("{}x", p["gyro"]["gain"].as_f64().unwrap_or(1.)),
                    ));
                    out.push((
                        "enable",
                        tr("On"),
                        button(self.family, layout["gyro_enable"]["bit"].as_u64()),
                    ));
                }
            }
            Some("trackpad") => out.push(("trackpad", tr("Mode"), self.summary(&c))),
            _ => {
                let (layer, b) = self.binding_set(&c);
                out.push(("does", tr("Action"), self.summary(&c)));
                if let Some(b) = b {
                    let a = &b["activator"];
                    let name = match a["type"].as_str() {
                        Some("long_press") => tr("Long press"),
                        Some("double_press") => tr("Double press"),
                        Some("chord") => tr("Chord"),
                        _ => tr("Press"),
                    };
                    out.push(("when", tr("When"), name.into()));
                    if a["type"] == "chord" {
                        let bit = chord(a);
                        out.push((
                            "chord",
                            tr("With"),
                            buttons(self.family)
                                .into_iter()
                                .find(|(i, _)| *i == bit)
                                .map_or_else(|| "LB".into(), |(_, name)| name),
                        ));
                    }
                }
                out.push(("layer", tr("Active"), button(self.family, layer)));
                if c["type"] == "trigger" {
                    out.push((
                        "threshold",
                        tr("Threshold"),
                        percent(&p["triggers"][i]["threshold"]),
                    ))
                }
            }
        }
        out
    }
}
fn chord(a: &Value) -> usize {
    a["buttons"]
        .as_u64()
        .filter(|b| *b > 0)
        .map_or(4, |b| b.trailing_zeros() as usize)
}
fn same(a: &Value, b: &Value) -> bool {
    b.as_object()
        .is_some_and(|keys| keys.iter().all(|(k, v)| a[k] == *v))
}

pub(super) fn rebind(e: &Editor, action: Value, activator: Option<Value>) -> Option<Value> {
    let source = e.source();
    let (layer, old) = e.binding_set(&source);
    let mut p = e.layout["profile"].clone();
    if !p.is_object() {
        return None;
    }
    let layout = &mut p["layout"];
    let set = if let Some(bit) = layer {
        if layout["layers"].is_null() {
            layout["layers"] = json!([])
        }
        let layers = layout["layers"].as_array_mut()?;
        let index = if let Some(i) = layers.iter().position(|l| l["hold_button"] == bit) {
            i
        } else {
            if layers.len() >= 4 {
                return None;
            }
            layers.push(json!({"hold_button":bit,"bindings":{}}));
            layers.len() - 1
        };
        &mut layers[index]["bindings"]
    } else {
        &mut layout["base"]
    };
    if set["bindings"].is_null() {
        set["bindings"] = json!([])
    }
    let list = set["bindings"].as_array_mut()?;
    list.retain(|b| !same(&b["source"], &source));
    if !action.is_null() {
        let mut entry = old
            .cloned()
            .unwrap_or(json!({"source":source,"activator":{"type":"press"}}));
        entry["action"] = action;
        if let Some(a) = activator {
            entry["activator"] = a
        }
        list.push(entry);
    }
    if let Some(layers) = layout["layers"].as_array_mut() {
        layers.retain(|l| {
            l["bindings"]["bindings"]
                .as_array()
                .is_some_and(|b| !b.is_empty())
        })
    }
    Some(p)
}
impl Panel {
    pub fn adjust_layout(&mut self, key: &str, d: i32) -> Calls {
        let Some(e) = self.editor.as_mut() else {
            return vec![];
        };
        if e.busy || e.screen != Screen::Binding {
            return vec![];
        }
        let c = e.source();
        if key == "layer" {
            e.change_layer(d);
            return vec![];
        }
        if key == "chord" || key == "when" {
            let Some(b) = e.binding(&c) else {
                return vec![];
            };
            let a = &b["activator"];
            let options = buttons(e.family)
                .into_iter()
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            let mode = if key == "chord" {
                "chord"
            } else {
                cycle(
                    &["press", "long_press", "double_press", "chord"],
                    a["type"].as_str().unwrap_or("press"),
                    d,
                )
            };
            let bit = if key == "chord" {
                cycle(&options, chord(a), d)
            } else {
                4
            };
            let next = match mode {
                "chord" => json!({"type":"chord","buttons":1u64<<bit}),
                "long_press" => json!({"type":mode,"ms":500}),
                "double_press" => json!({"type":mode,"ms":300}),
                _ => json!({"type":"press"}),
            };
            let action = b["action"].clone();
            return self.bind(action, Some(next));
        }
        let Some(p) = adjust(e, key, d) else {
            return vec![];
        };
        self.save_profile(p)
    }
}

fn adjust(e: &Editor, key: &str, d: i32) -> Option<Value> {
    let c = e.source();
    let mut p = e.layout["profile"].clone();
    if !p.is_object() || !e.fields().iter().any(|(k, _, _)| *k == key) {
        return None;
    }
    let i = c["index"].as_u64().unwrap_or_default() as usize;
    let side = c["side"].as_str().unwrap_or_default();
    let step = |v: &Value, max: f64| {
        ((v.as_f64().unwrap_or_default() * 100.).round() + 5. * d as f64).clamp(0., max) / 100.
    };
    match key {
        "threshold" => {
            let mut triggers = [json!({}), json!({})];
            for (index, t) in triggers.iter_mut().enumerate() {
                if p["triggers"][index].is_object() {
                    *t = p["triggers"][index].clone()
                }
                if t["threshold"].is_null() {
                    t["threshold"] = json!(0)
                }
            }
            let v = &mut triggers[i]["threshold"];
            *v = json!(step(v, 90.));
            p["triggers"] = json!(triggers);
        }
        "use" | "speed" => {
            let ptr = &mut p["layout"]["base"]["pointer"];
            let speed = ptr["speed"].as_i64().unwrap_or(1500);
            *ptr = if key == "speed" {
                json!({"side":side,"speed":(speed+250*d as i64).clamp(500,4000)})
            } else if ptr["side"] == side {
                Value::Null
            } else {
                json!({"side":side,"speed":speed})
            };
        }
        "dead_zone" | "curve" | "invert_x" | "invert_y" => {
            let stick = &mut p[format!("{side}_stick")];
            for (k, v) in [
                ("dead_zone", json!(0)),
                ("curve", json!("linear")),
                ("invert_x", json!(false)),
                ("invert_y", json!(false)),
            ] {
                if stick[k].is_null() {
                    stick[k] = v
                }
            }
            stick[key] = match key {
                "dead_zone" => json!(step(&stick[key], 50.)),
                "curve" => {
                    let n = cycle(
                        &[0., 2., 0.5],
                        stick[key]["power"]["exponent"].as_f64().unwrap_or(0.),
                        d,
                    );
                    if n == 0. {
                        json!("linear")
                    } else {
                        json!({"power":{"exponent":n}})
                    }
                }
                _ => json!(stick[key] != true),
            }
        }
        "gyro" => {
            p["gyro"] = if p["gyro"]["mode"] == "mouse" {
                json!({"mode":"motion"})
            } else {
                json!({"mode":"mouse","gain":1})
            }
        }
        "gain" => {
            p["gyro"]["gain"] =
                json!((p["gyro"]["gain"].as_f64().unwrap_or(1.) + d as f64 * 0.25).clamp(0.25, 4.))
        }
        "enable" => {
            let choices = std::iter::once(None)
                .chain(buttons(e.family).into_iter().map(|(i, _)| Some(i as u64)))
                .collect::<Vec<_>>();
            p["layout"]["gyro_enable"] =
                cycle(&choices, p["layout"]["gyro_enable"]["bit"].as_u64(), d).map_or_else(
                    || json!({"type":"always"}),
                    |bit| json!({"type":"button","bit":bit}),
                );
        }
        "trackpad" => {
            let pads_field = &mut p["layout"]["trackpads"];
            if pads_field.is_null() {
                *pads_field = json!([null, null])
            }
            let current = pad_index(pads_field.get(i)?).unwrap_or(0);
            pads_field[i] = pads()[(current as i32 + d).rem_euclid(6) as usize].clone();
        }
        _ => return None,
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn editor(control: usize) -> Editor {
        Editor {
            family: 4,
            control,
            screen: Screen::Binding,
            layout: json!({"profile":{"version":1}}),
            ..Default::default()
        }
    }
    fn change(e: &mut Editor, k: &str, d: i32) {
        e.layout["profile"] = adjust(e, k, d).unwrap()
    }
    #[test]
    fn sticks_share_one_pointer_and_keep_speed() {
        let mut e = editor(8);
        change(&mut e, "use", 1);
        change(&mut e, "speed", 1);
        change(&mut e, "curve", 1);
        change(&mut e, "dead_zone", 1);
        change(&mut e, "invert_y", 1);
        e.control = 9;
        change(&mut e, "use", 1);
        let p = &e.layout["profile"];
        assert_eq!(
            p["layout"]["base"]["pointer"],
            json!({"side":"right","speed":1750})
        );
        assert_eq!(
            p["left_stick"],
            json!({"curve":{"power":{"exponent":2.0}},"dead_zone":0.05,"invert_y":true,"invert_x":false})
        );
    }
    #[test]
    fn trigger_preserves_other_threshold_and_fields() {
        let mut e = editor(6);
        e.layout["profile"]["triggers"] = json!([{"threshold":0.9,"extra":true},{"threshold":0.5}]);
        change(&mut e, "threshold", 1);
        assert_eq!(
            e.layout["profile"]["triggers"],
            json!([{"threshold":0.9,"extra":true},{"threshold":0.5}])
        );
    }
    #[test]
    fn gyro_and_trackpads_follow_family_and_keep_the_other_pad() {
        assert!(controls(1).iter().all(|(_, c)| c["type"] != "gyro"));
        let mut e = editor(controls(4).len() - 3);
        change(&mut e, "gyro", 1);
        change(&mut e, "gain", 1);
        change(&mut e, "enable", 1);
        assert_eq!(
            e.layout["profile"]["gyro"],
            json!({"mode":"mouse","gain":1.25})
        );
        assert_eq!(
            e.layout["profile"]["layout"]["gyro_enable"],
            json!({"type":"button","bit":0})
        );
        e.control += 1;
        change(&mut e, "trackpad", 1);
        change(&mut e, "trackpad", 1);
        e.control += 1;
        change(&mut e, "trackpad", -1);
        assert_eq!(
            e.layout["profile"]["layout"]["trackpads"],
            json!([{"mode":"mouse","span":1200,"inertia_ms":150},{"mode":"stick","side":"right"}])
        );
    }
    #[test]
    fn removal_prunes_empty_layer_and_preserves_base_direction() {
        let mut e = editor(8);
        e.direction = Some(0);
        let key = json!({"type":"key","code":57});
        e.layout["profile"] = rebind(&e, key.clone(), None).unwrap();
        for i in 0..4 {
            e.change_layer(1);
            assert_eq!(e.layer, Some(Some(i)));
            e.layout["profile"] =
                rebind(&e, key.clone(), Some(json!({"type":"chord","buttons":16}))).unwrap();
        }
        e.change_layer(1);
        assert_eq!(e.layer, Some(None));
        e.change_layer(-1);
        e.layout["profile"] = rebind(&e, Value::Null, None).unwrap();
        assert_eq!(
            e.layout["profile"]["layout"]["layers"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert!(e.binding(&e.source()).is_none());
        e.layer = None;
        assert_eq!(e.binding(&e.source()).unwrap()["action"], key);
    }
}
