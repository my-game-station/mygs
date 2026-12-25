//! Per-family layout editing. Keep unknown profile fields and never write an inherited
//! profile back over the family's default. Select a fresh layout only after set succeeds.
use super::*;
use crate::i18n::{later, tr, tr_with};
mod analog;
pub use analog::DIRECTIONS;
pub const FAMILIES: [(&str, &str); 5] = [
    ("default", later("All")),
    ("xbox", "Xbox"),
    ("playstation", "PlayStation"),
    ("nintendo", "Nintendo"),
    ("steam", "Steam"),
];
fn buttons(family: usize) -> Vec<(usize, String)> {
    let back = |n: u8| tr_with("Back {n}", &[("n", &n)]);
    let mut names = [
        "A",
        "B",
        "X",
        "Y",
        "LB",
        "RB",
        tr("View"),
        tr("Menu"),
        "Xbox",
        tr("Left stick press"),
        tr("Right stick press"),
        "LT",
        "RT",
        tr("Touchpad"),
        tr("Share"),
        "",
        "",
        "",
        "",
        "",
    ];
    match family {
        2 => {
            names[..13].copy_from_slice(&[
                tr("Cross"),
                tr("Circle"),
                tr("Square"),
                tr("Triangle"),
                "L1",
                "R1",
                tr("Create"),
                tr("Options"),
                "PS",
                "L3",
                "R3",
                "L2",
                "R2",
            ]);
            names[14] = tr("Mute")
        }
        3 => {
            names[..9].copy_from_slice(&[
                "B",
                "A",
                "Y",
                "X",
                "L",
                "R",
                tr("Minus"),
                tr("Plus"),
                "Home",
            ]);
            names[11] = "ZL";
            names[12] = "ZR";
            names[14] = tr("Capture")
        }
        4 => names[8] = "Steam",
        _ => {}
    }
    names
        .into_iter()
        .enumerate()
        .filter(|(i, _)| match i {
            11 | 12 | 15 => false,
            13 => matches!(family, 0 | 2),
            14 => family != 4,
            16.. => family != 3,
            _ => true,
        })
        .chain([(11, names[11]), (12, names[12])])
        .map(|(i, name)| {
            let own = i.checked_sub(15).filter(|n| *n > 0);
            (i, own.map_or_else(|| name.to_owned(), |n| back(n as u8)))
        })
        .collect()
}
pub fn controls(family: usize) -> Vec<(String, Value)> {
    let mut all = buttons(family)
        .into_iter()
        .map(|(bit, label)| (label, json!({"type":"button","bit":bit})))
        .collect::<Vec<_>>();
    all.splice(
        6..6,
        ["up", "down", "left", "right"].map(|direction| {
            let name = match direction {
                "up" => tr("D-pad up"),
                "down" => tr("D-pad down"),
                "left" => tr("D-pad left"),
                _ => tr("D-pad right"),
            };
            (name.into(), json!({"type":"dpad","direction":direction}))
        }),
    );
    let triggers = all.split_off(all.len() - 2);
    all.splice(
        6..6,
        triggers
            .into_iter()
            .enumerate()
            .map(|(index, (label, _))| (label, json!({"type":"trigger","index":index})))
            .chain([
                (
                    tr("Left stick").into(),
                    json!({"type":"analog","side":"left"}),
                ),
                (
                    tr("Right stick").into(),
                    json!({"type":"analog","side":"right"}),
                ),
            ]),
    );
    if family != 1 {
        all.push((tr("Gyro").into(), json!({"type":"gyro"})))
    }
    if family == 4 {
        for (index, name) in [tr("Left trackpad"), tr("Right trackpad")]
            .iter()
            .enumerate()
        {
            all.push((name.to_string(), json!({"type":"trackpad","index":index})))
        }
    }
    all
}
pub fn actions(family: usize, muted: bool) -> Vec<(String, Value)> {
    let mut out = vec![(
        if muted {
            tr("Nothing")
        } else {
            tr("Not changed")
        }
        .into(),
        Value::Null,
    )];
    out.extend(
        buttons(family)
            .into_iter()
            .map(|(bit, name)| (name, json!({"type":"button","bit":bit}))),
    );
    for (first, row) in [
        (16, "QWERTYUIOP"),
        (30, "ASDFGHJKL"),
        (44, "ZXCVBNM"),
        (2, "1234567890"),
    ] {
        out.extend(
            row.chars()
                .enumerate()
                .map(|(i, k)| (k.to_string(), json!({"type":"key","code":first+i}))),
        )
    }
    for (code, label) in [
        (57, tr("Space")),
        (28, tr("Enter")),
        (1, tr("Escape")),
        (15, tr("Tab")),
        (14, "Backspace"),
        (42, "Shift"),
        (29, "Ctrl"),
        (56, "Alt"),
        (58, "Caps Lock"),
        (103, tr("Up arrow")),
        (108, tr("Down arrow")),
        (105, tr("Left arrow")),
        (106, tr("Right arrow")),
        (59, "F1"),
        (60, "F2"),
        (61, "F3"),
        (62, "F4"),
        (63, "F5"),
        (64, "F6"),
        (65, "F7"),
        (66, "F8"),
        (67, "F9"),
        (68, "F10"),
        (87, "F11"),
        (88, "F12"),
        (110, "Insert"),
        (111, "Delete"),
        (102, tr("Home")),
        (107, "End"),
        (104, "Page Up"),
        (109, "Page Down"),
        (12, tr("Minus")),
        (13, tr("Equals")),
        (41, tr("Grave")),
        (26, tr("Left bracket")),
        (27, tr("Right bracket")),
        (39, tr("Semicolon")),
        (40, tr("Apostrophe")),
        (51, tr("Comma")),
        (52, tr("Period")),
        (53, tr("Slash")),
        (43, tr("Backslash")),
    ] {
        out.push((label.into(), json!({"type":"key","code":code})))
    }
    for (button, name) in [
        tr("Left click"),
        tr("Right click"),
        tr("Middle click"),
        tr("Mouse back"),
        tr("Mouse forward"),
    ]
    .into_iter()
    .enumerate()
    {
        out.push((name.into(), json!({"type":"mouse_button","button":button})))
    }
    for (name, rate) in [
        (tr("Wheel up"), [0, 10]),
        (tr("Wheel down"), [0, -10]),
        (tr("Wheel left"), [-10, 0]),
        (tr("Wheel right"), [10, 0]),
    ] {
        out.push((name.into(), json!({"type":"wheel","rate":rate})))
    }
    out
}

pub fn active_name(list: &Value, family: usize) -> String {
    let id = effective(list, family);
    list["layouts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["id"] == id)
        .and_then(|item| item["name"].as_str())
        .unwrap_or(tr("Default"))
        .into()
}
fn effective(list: &Value, family: usize) -> Value {
    list["active"][FAMILIES[family].0]
        .as_str()
        .map_or_else(|| list["active"]["default"].clone(), Value::from)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Main,
    Binding,
    Action,
    Template,
    Saved,
}
#[derive(Default)]
pub struct Editor {
    pub family: usize,
    pub screen: Screen,
    pub control: usize,
    pub direction: Option<usize>,
    /// Unspecified shows the first binding. Explicit None selects the base set.
    pub layer: Option<Option<u64>>,
    pub layout: Value,
    pub busy: bool,
    pub error: Option<String>,
    pub closing: bool,
}
impl Editor {
    pub fn binding(&self, source: &Value) -> Option<&Value> {
        self.binding_set(source).1
    }
    pub fn choices(&self) -> Vec<(String, Value)> {
        actions(
            self.family,
            self.layout["profile"]["layout"]["mute_controller"] == true,
        )
    }
    pub fn summary(&self, source: &Value) -> String {
        if let Some(summary) = self.extra_summary(source) {
            return summary;
        }
        let current = self.binding(source).map_or(&Value::Null, |b| &b["action"]);
        self.choices()
            .into_iter()
            .find(|(_, a)| a == current)
            .map_or_else(|| tr("Custom").into(), |(label, _)| label)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Read,
    Template,
    Save(Option<String>),
    Select,
}
type Calls = Vec<(PanelThen, &'static str, Value)>;
impl Panel {
    fn layout_call(&mut self, op: Op, name: &'static str, mut args: Value) -> Calls {
        let Some(editor) = &mut self.editor else {
            return vec![];
        };
        editor.busy = true;
        editor.error = None;
        args["game"] = json!(self.game_id);
        args["hostId"] = json!(self.host);
        vec![(PanelThen::Controller(op), name, args)]
    }
    pub fn family(&mut self, family: usize) -> Calls {
        let id = effective(&self.layouts, family);
        self.editor = Some(Editor {
            family,
            layout: json!({"profile":{"version":1}}),
            ..Default::default()
        });
        if id.is_string() {
            self.editor.as_mut().unwrap().layout = Value::Null;
            return self.layout_call(Op::Read, "layouts.get", json!({"layout_id":id}));
        }
        vec![]
    }
    pub fn select_layout(&mut self, id: Value) -> Calls {
        let Some(editor) = &self.editor else {
            return vec![];
        };
        self.layout_call(
            Op::Select,
            "layouts.select",
            json!({"choice":FAMILIES[editor.family].0,"layout_id":id}),
        )
    }
    pub fn template(&mut self, id: Value) -> Calls {
        if id.is_null() {
            return self.save_profile(json!({"version":1}));
        }
        self.layout_call(Op::Template, "layouts.get", json!({"layout_id":id}))
    }
    pub fn bind(&mut self, action: Value, activator: Option<Value>) -> Calls {
        let Some(editor) = &self.editor else {
            return vec![];
        };
        let Some(profile) = analog::rebind(editor, action, activator) else {
            return vec![];
        };
        self.save_profile(profile)
    }
    fn save_profile(&mut self, profile: Value) -> Calls {
        let Some(editor) = &self.editor else {
            return vec![];
        };
        let (family, title) = FAMILIES[editor.family];
        let mut layout = editor.layout.clone();
        let (id, new) = if let Some(id) = self.layouts["active"][family].as_str() {
            (id.to_owned(), false)
        } else {
            // The layout's name on the host, in every language.
            let name = if family == "default" { "Custom" } else { title };
            let mut n = 1;
            loop {
                let id = if n == 1 {
                    name.to_lowercase()
                } else {
                    format!("{}-{n}", name.to_lowercase())
                };
                let title = if n == 1 {
                    name.into()
                } else {
                    format!("{name} {n}")
                };
                if !self.layouts["layouts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|v| v["id"] == id || v["name"] == title)
                {
                    layout = json!({"name":title});
                    break (id, true);
                }
                n += 1;
            }
        };
        layout["profile"] = profile;
        self.layout_call(
            Op::Save(new.then(|| id.clone())),
            "layouts.set",
            json!({"layout_id":id,"layout":layout}),
        )
    }
    pub(super) fn controller_reply(&mut self, op: Op, result: Result<Value, Value>) -> Calls {
        let Some(editor) = &mut self.editor else {
            return vec![];
        };
        editor.busy = false;
        let reply = match result {
            Ok(v) if v["ok"] != false => v,
            Err(e) | Ok(e) => {
                editor.closing = false;
                editor.error = Some(crate::state::launch::Failure::from_error(&e).message);
                return vec![];
            }
        };
        if reply["layouts"].is_array() {
            self.layouts = reply.clone()
        }
        if reply["live"] == "failed" {
            editor.error = Some(tr("Could not apply layout").into())
        }
        match op {
            Op::Read => editor.layout = reply["layout"].clone(),
            Op::Template => {
                if reply["layout"]["profile"].is_object() {
                    return self.save_profile(reply["layout"]["profile"].clone());
                }
            }
            Op::Save(Some(id)) => return self.select_layout(json!(id)),
            Op::Select | Op::Save(None) => {
                let id = effective(&self.layouts, editor.family);
                if id.is_string() {
                    return self.layout_call(Op::Read, "layouts.get", json!({"layout_id":id}));
                }
                editor.layout = json!({"profile":{"version":1}});
            }
        }
        if editor.closing {
            self.editor = None
        }
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inherited_profile_copies_unknown_fields_before_selecting_the_new_layout() {
        let g = Game {
            id: "g".into(),
            host_id: "p1".into(),
            online: true,
            raw: Value::Null,
            title: "G".into(),
            source: "local".into(),
        };
        let (mut p, _) = Panel::open(&g, &Value::Null);
        p.layouts = json!({"active":{"default":"old"},"layouts":[{"id":"xbox","name":"Xbox"},{"id":"old","name":"Old"}]});
        assert_eq!(p.family(1)[0].2["layout_id"], "old");
        p.controller_reply(
            Op::Read,
            Ok(json!({"layout":{"name":"Old","profile":{"version":1,"future":3}}})),
        );
        let calls = p.bind(json!({"type":"key","code":57}), None);
        let args = &calls[0].2;
        assert_eq!(args["hostId"], "p1");
        assert_eq!(args["game"], "g");
        assert_eq!(args["layout_id"], "xbox-2");
        assert_eq!(args["layout"]["profile"]["future"], 3);
        assert_eq!(
            args["layout"]["profile"]["layout"]["base"]["bindings"][0],
            json!({"source":{"type":"button","bit":0},"activator":{"type":"press"},"action":{"type":"key","code":57}})
        );
        let next = p.reply(calls[0].0.clone(), Ok(json!({"ok":true})), &Value::Null);
        assert_eq!(next[0].1, "layouts.select");
        assert_eq!(next[0].2["choice"], "xbox");
    }
}
