//! Value checks: what an item can hold, and the older forms a stored value may come in.

use crate::{Entry, Item, Kind, TextFormat};
use serde_json::Value;
use std::collections::BTreeSet;

/// Default `max_len` of a `text`, `secret` or `list` entry (sheet 1.3).
pub const TEXT_LEN: u32 = 1024;
/// Default `max_items` of a `list` (sheet 1.3).
pub const LIST_ITEMS: u32 = 256;

/// Lower-case `#rrggbb` when `text` is `#` and six hex digits in either case; nothing else
/// (no short form, name or alpha).
pub fn colour(text: &str) -> Option<String> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_lowercase()))
}

/// A `Control=Input` binding: both sides present, one line.
pub fn is_binding(text: &str) -> bool {
    text.split_once('=')
        .is_some_and(|(c, i)| !c.trim().is_empty() && !i.trim().is_empty())
        && !text.chars().any(char::is_control)
        && text.chars().count() <= TEXT_LEN as usize
}

fn is_absolute(s: &str) -> bool {
    std::path::Path::new(s).is_absolute()
}

fn within(n: i64, min: Option<i64>, max: Option<i64>) -> bool {
    min.is_none_or(|m| n >= m) && max.is_none_or(|m| n <= m)
}

fn distinct_in(a: &[Value], known: impl Fn(&str) -> bool) -> Option<Vec<&str>> {
    let mut seen = BTreeSet::new();
    a.iter()
        .map(|e| e.as_str().filter(|s| known(s) && seen.insert(*s)))
        .collect()
}

/// Whether `v` is a value this item can hold. Null never is; neither is any non-value kind.
pub fn holds(item: &Item, v: &Value) -> bool {
    match &item.kind {
        Kind::Switch => v.is_boolean(),
        Kind::Choice { options, .. } => v
            .as_str()
            .is_some_and(|s| options.iter().any(|o| o.value == s)),
        Kind::Multi {
            options,
            min_items,
            max_items,
        } => v.as_array().is_some_and(|a| {
            a.len() >= min_items.unwrap_or(0) as usize
                && a.len() <= max_items.map_or(options.len(), |n| n as usize)
                && distinct_in(a, |s| options.iter().any(|o| o.value == s)).is_some()
        }),
        Kind::Slider { min, max, .. } => v
            .as_i64()
            .is_some_and(|n| within(n, Some(*min), Some(*max))),
        Kind::Number { min, max, .. } => v.as_i64().is_some_and(|n| within(n, *min, *max)),
        Kind::Text {
            max_len,
            format,
            nullable,
            ..
        } => v.as_str().is_some_and(|s| {
            s.chars().count() <= max_len.unwrap_or(TEXT_LEN) as usize
                && match format {
                    Some(TextFormat::Binding) => {
                        is_binding(s)
                            || (s.is_empty() && (*nullable || item.default.as_str() == Some("")))
                    }
                    Some(TextFormat::Command | TextFormat::Unknown) | None => true,
                }
        }),
        Kind::Secret { max_len } => v
            .as_str()
            .is_some_and(|s| s.chars().count() <= max_len.unwrap_or(TEXT_LEN) as usize),
        Kind::Path { nullable, .. } => v
            .as_str()
            .is_some_and(|s| (s.is_empty() && *nullable) || is_absolute(s)),
        Kind::List {
            entry,
            max_items,
            max_len,
            ..
        } => v.as_array().is_some_and(|a| {
            a.len() <= max_items.unwrap_or(LIST_ITEMS) as usize
                && a.iter().all(|e| {
                    e.as_str().is_some_and(|s| {
                        s.chars().count() <= max_len.unwrap_or(TEXT_LEN) as usize
                            && match entry {
                                Entry::Text => true,
                                Entry::Binding => is_binding(s),
                                Entry::Path => is_absolute(s),
                            }
                    })
                })
        }),
        Kind::Colour { nullable, .. } => v
            .as_str()
            .is_some_and(|s| (s.is_empty() && *nullable) || colour(s).as_deref() == Some(s)),
        Kind::Range { min, max, .. } => match v.as_array().map(Vec::as_slice) {
            Some([lo, hi]) => match (lo.as_i64(), hi.as_i64()) {
                (Some(lo), Some(hi)) => {
                    lo <= hi && within(lo, *min, *max) && within(hi, *min, *max)
                }
                _ => false,
            },
            _ => false,
        },
        Kind::ToggleList { entries, .. } => v
            .as_array()
            .is_some_and(|a| distinct_in(a, |s| entries.iter().any(|t| t.id == s)).is_some()),
        Kind::Info { .. }
        | Kind::Button { .. }
        | Kind::Rows { .. }
        | Kind::Cards { .. }
        | Kind::Progress { .. }
        | Kind::Unknown => false,
    }
}

/// `v` as a value of `item`: `v` itself when it holds, else the older forms (`"true"`, `"5"`,
/// `5.0`, an option label, a list as JSON text, an integer for a choice of numbers, a colour in
/// upper case). `None` when it does not fit.
pub fn coerce(item: &Item, v: &Value) -> Option<Value> {
    if holds(item, v) {
        return Some(v.clone());
    }
    let int = |n: &serde_json::Number| {
        n.as_f64()
            .filter(|x| x.fract() == 0.0 && x.abs() < 9e15)
            .map(|x| x as i64)
    };
    let c = match (&item.kind, v) {
        (Kind::Slider { .. } | Kind::Number { .. }, Value::Number(n)) => Value::from(int(n)?),
        (Kind::Slider { .. } | Kind::Number { .. }, Value::String(s)) => {
            Value::from(s.parse::<i64>().ok()?)
        }
        (Kind::Switch, Value::String(s)) if s == "true" || s == "false" => Value::Bool(s == "true"),
        (Kind::Choice { options, .. }, Value::String(s)) => {
            Value::String(options.iter().find(|o| o.label == *s)?.value.clone())
        }
        // A number field that became a choice of the same numbers (stored before the change).
        (Kind::Choice { .. }, Value::Number(n)) if n.is_i64() => Value::String(n.to_string()),
        (Kind::Colour { .. }, Value::String(s)) => Value::String(colour(s)?),
        (
            Kind::Multi { .. } | Kind::Range { .. } | Kind::List { .. } | Kind::ToggleList { .. },
            Value::String(s),
        ) => {
            let parsed: Value = serde_json::from_str(s).ok()?;
            return (!parsed.is_string())
                .then(|| coerce(item, &parsed))
                .flatten();
        }
        (Kind::Range { .. }, Value::Array(a)) => match a.as_slice() {
            [Value::Number(lo), Value::Number(hi)] => Value::from(vec![int(lo)?, int(hi)?]),
            _ => return None,
        },
        _ => return None,
    };
    holds(item, &c).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Item;
    use serde_json::{Value, json};

    fn item(v: Value) -> Item {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn coerce_reads_the_protocol_1_text_forms() {
        let on = item(json!({"id": "on", "label": "On", "kind": "switch", "scope": "device"}));
        let n = item(
            json!({"id": "n", "label": "N", "kind": "number", "min": 0, "max": 9, "scope": "device"}),
        );
        let e = item(
            json!({"id": "e", "label": "E", "kind": "choice", "options": [{"value": "fit", "label": "Fit"}], "scope": "device"}),
        );
        let s = item(json!({"id": "s", "label": "S", "kind": "text", "scope": "device"}));
        assert_eq!(
            (
                coerce(&on, &json!("true")),
                coerce(&on, &json!(false)),
                coerce(&on, &json!("yes")),
                coerce(&on, &json!(1))
            ),
            (Some(json!(true)), Some(json!(false)), None, None)
        );
        assert_eq!(
            (
                coerce(&n, &json!("5")),
                coerce(&n, &json!(5.0)),
                coerce(&n, &json!(2.5)),
                coerce(&n, &json!("10")),
                coerce(&n, &json!(true))
            ),
            (Some(json!(5)), Some(json!(5)), None, None, None)
        );
        assert_eq!(
            (
                coerce(&e, &json!("fit")),
                coerce(&e, &json!("Fit")),
                coerce(&e, &json!("fill"))
            ),
            (Some(json!("fit")), Some(json!("fit")), None)
        );
        assert_eq!(
            (
                coerce(&s, &json!("x")),
                coerce(&s, &json!(1)),
                coerce(&s, &json!("é".repeat(1025)))
            ),
            (Some(json!("x")), None, None)
        );
    }

    #[test]
    fn an_int_stored_before_an_item_became_a_choice_still_fits() {
        let kb = item(
            json!({"id": "kb", "label": "Keyboard", "kind": "choice", "scope": "device", "default": "0",
            "options": [{"value": "0", "label": "Shared"}, {"value": "2", "label": "Player 2"}]}),
        );
        assert_eq!(coerce(&kb, &json!(2)), Some(json!("2")));
        assert_eq!(
            (coerce(&kb, &json!(3)), coerce(&kb, &json!(2.5))),
            (None, None)
        );
    }

    #[test]
    fn colours_are_lower_case_rrggbb() {
        let light = item(
            json!({"id": "l", "label": "L", "kind": "colour", "scope": "device", "nullable": true}),
        );
        let strict = item(json!({"id": "s", "label": "S", "kind": "colour", "scope": "device"}));
        for (input, want) in [
            ("#0030ff", Some("#0030ff")),
            ("#0030FF", Some("#0030ff")),
            ("#A1b2C3", Some("#a1b2c3")),
            ("", Some("")),
            ("#fff", None),
            ("red", None),
            ("#80ff0000", None),
            ("0030ff", None),
            ("#0030fg", None),
            (" #0030ff", None),
            ("#0030ff ", None),
        ] {
            assert_eq!(
                coerce(&light, &json!(input)),
                want.map(|w| json!(w)),
                "{input:?}"
            );
        }
        assert!(holds(&light, &json!("#0030ff")) && !holds(&light, &json!("#0030FF")));
        assert_eq!(
            (coerce(&strict, &json!("")), coerce(&strict, &json!(3))),
            (None, None)
        );
        assert_eq!(
            (colour("#ABCDEF"), colour("#abc")),
            (Some("#abcdef".to_string()), None)
        );
    }

    #[test]
    fn multi_holds_distinct_options_within_its_counts() {
        let opts = json!([{"value": "a", "label": "A"}, {"value": "b", "label": "B"}, {"value": "c", "label": "C"}]);
        let m = item(
            json!({"id": "m", "label": "M", "kind": "multi", "options": opts, "min_items": 1, "max_items": 2, "scope": "device"}),
        );
        let free = item(
            json!({"id": "f", "label": "F", "kind": "multi", "options": opts, "scope": "device"}),
        );
        assert_eq!(coerce(&m, &json!(["b", "a"])), Some(json!(["b", "a"])));
        assert_eq!(coerce(&m, &json!("[\"c\"]")), Some(json!(["c"])));
        for bad in [
            json!([]),
            json!(["a", "b", "c"]),
            json!(["a", "a"]),
            json!(["z"]),
            json!("a"),
            json!([1]),
            json!(null),
        ] {
            assert_eq!(coerce(&m, &bad), None, "accepted {bad}");
        }
        assert_eq!(
            (
                coerce(&free, &json!([])),
                coerce(&free, &json!(["a", "b", "c"]))
            ),
            (Some(json!([])), Some(json!(["a", "b", "c"])))
        );
    }

    #[test]
    fn range_holds_an_ordered_pair_inside_its_bounds() {
        let r = item(
            json!({"id": "dz", "label": "Dead zone", "kind": "range", "min": 0, "max": 100, "scope": "device"}),
        );
        assert_eq!(coerce(&r, &json!([10, 10])), Some(json!([10, 10])));
        assert_eq!(coerce(&r, &json!([10.0, 20.0])), Some(json!([10, 20])));
        assert_eq!(coerce(&r, &json!("[0,100]")), Some(json!([0, 100])));
        for bad in [
            json!([20, 10]),
            json!([-1, 10]),
            json!([0, 101]),
            json!([1]),
            json!([1, 2, 3]),
            json!([1.5, 2]),
            json!("5"),
            json!(null),
        ] {
            assert_eq!(coerce(&r, &bad), None, "accepted {bad}");
        }
    }

    #[test]
    fn lists_paths_bindings_and_toggles() {
        let map = item(
            json!({"id": "map", "label": "Map", "kind": "list", "entry": "binding", "max_items": 2, "max_len": 5, "scope": "device"}),
        );
        assert_eq!(
            coerce(&map, &json!(["a=b", "c=d"])),
            Some(json!(["a=b", "c=d"]))
        );
        for bad in [
            json!(["a=b", "c=d", "e=f"]),
            json!(["toolong=x"]),
            json!(["ab"]),
            json!(["=b"]),
            json!("a=b"),
        ] {
            assert_eq!(coerce(&map, &bad), None, "accepted {bad}");
        }
        let dirs = item(
            json!({"id": "d", "label": "D", "kind": "list", "entry": "path", "scope": "machine"}),
        );
        assert!(holds(&dirs, &json!(["/games"])) && !holds(&dirs, &json!(["games"])));
        let p = item(
            json!({"id": "p", "label": "P", "kind": "path", "nullable": true, "scope": "machine"}),
        );
        assert!(holds(&p, &json!("/x")) && holds(&p, &json!("")) && !holds(&p, &json!("x")));
        let cheats = item(
            json!({"id": "c", "label": "C", "kind": "toggle_list", "scope": "game",
            "entries": [{"id": "inf", "label": "Infinite"}, {"id": "max", "label": "Max"}]}),
        );
        assert!(holds(&cheats, &json!([])) && holds(&cheats, &json!(["max", "inf"])));
        assert!(!holds(&cheats, &json!(["inf", "inf"])) && !holds(&cheats, &json!(["nope"])));
        assert_eq!(coerce(&cheats, &json!("[\"inf\"]")), Some(json!(["inf"])));
        assert!(
            is_binding("Cross=Space")
                && !is_binding("Cross")
                && !is_binding(" =x")
                && !is_binding("a=b\n")
        );
    }

    #[test]
    fn read_only_kinds_and_null_never_hold() {
        for v in [
            json!({"id": "i", "label": "I", "kind": "info", "text": "t"}),
            json!({"id": "b", "label": "B", "kind": "button"}),
            json!({"id": "r", "label": "R", "kind": "rows", "rows": []}),
            json!({"id": "k", "label": "K", "kind": "cards", "cards": []}),
            json!({"id": "g", "label": "G", "kind": "progress", "job": "j"}),
        ] {
            assert!(!holds(&item(v), &json!("x")));
        }
        let sw = item(json!({"id": "s", "label": "S", "kind": "switch", "scope": "device"}));
        assert!(!holds(&sw, &json!(null)) && coerce(&sw, &json!(null)).is_none());
        let slider = item(
            json!({"id": "v", "label": "V", "kind": "slider", "min": 0, "max": 200, "scope": "device"}),
        );
        assert!(holds(&slider, &json!(200)) && !holds(&slider, &json!(201)));
    }
}
