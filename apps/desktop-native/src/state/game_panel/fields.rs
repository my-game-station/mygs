//! Host page item semantics, shared by the game banner and panel controls.
use super::*;
use crate::i18n::{tr, tr_with};
pub type Call = (PanelThen, &'static str, Value);
pub fn items(section: &Value) -> impl Iterator<Item = &Value> {
    section["items"].as_array().into_iter().flatten()
}
pub fn value(item: &Value) -> &Value {
    item.get("value").unwrap_or(&item["default"])
}
pub fn visible(page: &Value, item: &Value) -> bool {
    let test = &item["visible_if"];
    let Some(key) = test["key"].as_str() else {
        return true;
    };
    let equals = page["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(items)
        .any(|other| other["id"] == key && *value(other) == test["equals"]);
    equals != (test["not"] == true)
}
pub fn enabled(host: &str, running: bool, item: &Value) -> bool {
    if item["disabled"] == true
        || item["disabled_reason"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        return false;
    }
    match item["kind"].as_str() {
        Some("button") => host == "local" || item["remote"] == true,
        Some("info") => item["copy"] == true,
        Some(
            "switch" | "choice" | "slider" | "number" | "range" | "text" | "path" | "secret"
            | "multi" | "colour" | "list" | "toggle_list",
        ) => !running || item["restart"] == "live",
        _ => false,
    }
}
fn listed(item: &Value) -> impl Iterator<Item = &Value> {
    let values = if item["kind"] == "colour" {
        &item["palette"]
    } else {
        &item["options"]
    };
    values.as_array().into_iter().flatten()
}
fn named(option: &Value) -> Option<(Value, String)> {
    Some((
        option.get("value")?.clone(),
        option["label"].as_str()?.to_string(),
    ))
}
/// What can be chosen here; one served locked is another device's to choose.
pub fn options(item: &Value) -> Vec<(Value, String)> {
    listed(item)
        .filter(|o| o["disabled"] != true && o["locked"] != true)
        .filter_map(named)
        .collect()
}
pub fn display(item: &Value) -> String {
    let v = value(item);
    if item["kind"] == "secret" {
        return if v.is_null() || v == "" {
            tr("None")
        } else {
            "••••••"
        }
        .into();
    }
    if item["kind"] == "info" {
        return item["text"].as_str().unwrap_or_default().into();
    }
    if item["kind"] == "button" {
        return String::new();
    }
    if v.is_null() {
        return item["null_label"].as_str().unwrap_or(tr("None")).into();
    }
    let opts: Vec<_> = listed(item).filter_map(named).collect();
    let label = |v: &Value| {
        opts.iter().find(|(opt, _)| opt == v).map_or_else(
            || {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            },
            |(_, s)| s.clone(),
        )
    };
    if let Some(list) = v.as_array() {
        if list.is_empty() {
            return tr("None").into();
        }
        let labels: Vec<_> = list.iter().map(label).collect();
        return match &labels[..] {
            [from, to] if item["kind"] == "range" => {
                tr_with("{from} to {to}", &[("from", from), ("to", to)])
            }
            labels => labels.join(", "),
        };
    }
    if let Some(stop) = item["stops"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["value"] == *v)
        .and_then(|s| s["label"].as_str())
    {
        return stop.into();
    }
    let text = label(v);
    match item["unit"].as_str() {
        Some(unit) if !unit.is_empty() => format!("{text} {unit}"),
        _ => text,
    }
}
pub fn step(item: &Value, by: i32) -> Option<Value> {
    let old = value(item);
    match item["kind"].as_str()? {
        "switch" => Some(json!(old != true)),
        "choice" | "colour" => {
            let values = options(item);
            if values.is_empty() {
                return None;
            }
            let index = values.iter().position(|(v, _)| v == old).map_or(0, |i| {
                (i as i32 + by).rem_euclid(values.len() as i32) as usize
            });
            Some(values[index].0.clone())
        }
        "number" | "slider" => {
            let next = old.as_f64()? + item["step"].as_f64().unwrap_or(1.) * by as f64;
            let n = next
                .max(item["min"].as_f64().unwrap_or(f64::MIN))
                .min(item["max"].as_f64().unwrap_or(f64::MAX));
            Some(if n.fract() == 0. {
                json!(n as i64)
            } else {
                json!(n)
            })
        }
        _ => None,
    }
}
pub fn input(item: &Value, text: &str) -> Result<Value, &'static str> {
    if text.is_empty() && item["nullable"] == true {
        return Ok(Value::Null);
    }
    let check = |s: &str| {
        if item["max_len"]
            .as_u64()
            .is_some_and(|n| s.encode_utf16().count() > n as usize)
        {
            return Err(tr("Too long"));
        }
        if (item["format"] == "binding" || item["entry"] == "binding")
            && !s
                .split_once('=')
                .is_some_and(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        {
            return Err(tr("Use Control=Input"));
        }
        Ok(())
    };
    match item["kind"].as_str() {
        Some("list") => {
            let lines = text
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            if item["max_items"]
                .as_u64()
                .is_some_and(|n| lines.len() > n as usize)
            {
                return Err(tr("Too many entries"));
            }
            for s in &lines {
                check(s)?
            }
            Ok(json!(lines))
        }
        Some("number" | "slider" | "range") => {
            let number = |s: &str| {
                let n = s
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or(tr("Enter a number"))?;
                if item["min"].as_f64().is_some_and(|min| n < min)
                    || item["max"].as_f64().is_some_and(|max| n > max)
                {
                    return Err(tr("Outside range"));
                }
                Ok(if n.fract() == 0. {
                    json!(n as i64)
                } else {
                    json!(n)
                })
            };
            if item["kind"] == "range" {
                let (lo, hi) = text.split_once(',').ok_or(tr("Enter two numbers"))?;
                let (lo, hi) = (number(lo)?, number(hi)?);
                if lo.as_f64() > hi.as_f64() {
                    return Err(tr("Outside range"));
                }
                Ok(json!([lo, hi]))
            } else {
                number(text)
            }
        }
        Some("colour")
            if !(text.len() == 7
                && text.starts_with('#')
                && text[1..].bytes().all(|b| b.is_ascii_hexdigit())) =>
        {
            Err(tr("Use #RRGGBB"))
        }
        _ => {
            check(text)?;
            Ok(json!(text))
        }
    }
}

impl Panel {
    pub fn source_field(&self, id: &str) -> Option<(&Value, &Value)> {
        self.sections(self.tab).find_map(|s| {
            items(s)
                .find(|v| v["id"] == id && visible(&self.page, v))
                .map(|v| (s, v))
        })
    }
    pub fn source_write(&mut self, id: &str, next: Value) -> Option<Call> {
        let (s, item) = self.source_field(id)?;
        if !enabled(&self.host, self.running, item)
            || matches!(item["kind"].as_str(), Some("info" | "button"))
        {
            return None;
        }
        let section = s["id"].as_str()?.to_owned();
        let revision = s["revision"].clone();
        let delay = if matches!(
            item["kind"].as_str(),
            Some("slider" | "number" | "range" | "text" | "list")
        ) {
            350
        } else {
            0
        };
        let epoch = self.source_epoch.get().wrapping_add(1);
        self.source_epoch.set(epoch);
        let (ticket, values) = self.writes.schedule(epoch, &section, id, next, delay);
        self.writes.overlay(&mut self.page);
        Some((
            PanelThen::Pending(ticket),
            "page.set",
            json!({"hostId":self.host,"game":self.game_id,"section":section,"revision":revision,"values":values}),
        ))
    }
}
pub struct Draft {
    pub id: String,
    pub text: String,
    pub values: Vec<Value>,
    pub lines: iced::widget::text_editor::Content,
    pub error: Option<String>,
    pub submitting: bool,
}
impl Draft {
    pub fn new(item: &Value) -> Option<Self> {
        let values = value(item).as_array().cloned().unwrap_or_default();
        let text = match item["kind"].as_str()? {
            "secret" | "button" => String::new(),
            "range" => values
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            "list" => values
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
            _ => match value(item) {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                v => v.to_string(),
            },
        };
        Some(Self {
            id: item["id"].as_str()?.into(),
            lines: iced::widget::text_editor::Content::with_text(&text),
            text,
            values,
            error: None,
            submitting: false,
        })
    }
    pub fn result(&self, item: &Value) -> Result<Value, &'static str> {
        match item["kind"].as_str() {
            Some("multi") => {
                let n = self.values.len() as u64;
                if item["min_items"].as_u64().is_some_and(|v| n < v)
                    || item["max_items"].as_u64().is_some_and(|v| n > v)
                {
                    return Err(tr("Check the number selected"));
                }
                Ok(json!(self.values))
            }
            Some("list") => input(item, &self.lines.text()),
            _ => input(item, &self.text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conditions_search_other_sections_and_hide_unavailable_controls() {
        let p = json!({"sections":[{"items":[{"id":"show","default":true}]}]});
        assert!(visible(
            &p,
            &json!({"visible_if":{"key":"show","equals":true}})
        ));
        assert!(!visible(
            &p,
            &json!({"visible_if":{"key":"show","equals":false}})
        ));
        for (equals, shown) in [(true, false), (false, true)] {
            let unless = json!({"visible_if":{"key":"show","equals":equals,"not":true}});
            assert_eq!(visible(&p, &unless), shown);
        }
        assert!(!enabled("peer", false, &json!({"kind":"button"})));
        assert!(enabled(
            "peer",
            false,
            &json!({"kind":"button","remote":true})
        ));
        assert!(!enabled("local", true, &json!({"kind":"slider"})));
        assert!(enabled(
            "local",
            true,
            &json!({"kind":"slider","restart":"live"})
        ));
    }
    #[test]
    fn validates_pairs_bindings_and_lists() {
        let range = json!({"kind":"range","min":0,"max":10});
        assert_eq!(input(&range, "0, 9"), Ok(json!([0, 9])));
        assert!(input(&range, "8,3").is_err());
        assert!(input(&range, "0,11").is_err());
        let list = json!({"kind":"list","entry":"binding","max_items":2});
        assert_eq!(input(&list, " A=X\nB=Y "), Ok(json!(["A=X", "B=Y"])));
        assert!(input(&list, "bad").is_err());
        assert_eq!(
            display(&json!({"kind":"secret","value":"hidden"})),
            "••••••"
        );
    }
    #[test]
    fn steps_skip_disabled_choices_and_honour_numeric_bounds() {
        let item = json!({"kind":"choice","options":[{"value":0,"label":"Zero"},{"value":1,"disabled":true,"label":"One"},{"value":2,"label":"Two"}],"value":0});
        assert_eq!(step(&item, 1), Some(json!(2)));
        let mut item = item;
        item["options"][1] = json!({"value":1,"locked":true,"label":"One"});
        assert_eq!(step(&item, 1), Some(json!(2)));
        item["value"] = json!(1);
        assert_eq!(display(&item), "One", "the host's own choice is named");
        assert_eq!(
            step(&json!({"kind":"slider","value":9,"step":2,"max":10}), 1),
            Some(json!(10))
        );
    }
}
