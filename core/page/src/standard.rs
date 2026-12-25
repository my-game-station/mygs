//! Standard settings (sheet 2): support declarations, value selection and applied values.

use crate::Restart;
use crate::validate::{quoted, short_line};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The standard settings keys, in the order clients show them.
pub const KEYS: [&str; 10] = [
    "display.resolution",
    "display.fps",
    "display.refresh_rate",
    "display.vrr",
    "display.hdr",
    "perf.upscaling",
    "perf.upscaler",
    "perf.render_scale",
    "perf.low_latency",
    "perf.frame_generation",
];
/// Keys whose values are ordered (the clamp picks the nearest lower value).
pub const ORDERED: [&str; 4] = [
    "display.resolution",
    "display.fps",
    "display.refresh_rate",
    "perf.render_scale",
];
/// Keys every source gets in `launch.plan` `standard`, whatever it declares.
pub const ALWAYS_SENT: [&str; 3] = ["display.resolution", "display.fps", "display.hdr"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Honoured,
    Override,
    Fixed,
    Unsupported,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applier {
    #[default]
    Source,
    /// MyGS applies the value.
    Mygs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Support {
    pub level: Level,
    /// When a change takes effect. Absent means `next_launch`.
    #[serde(default = "next_launch")]
    pub live: Restart,
    #[serde(default)]
    pub applier: Applier,
    /// The values this source can take, in the registry's value form. Empty means every
    /// registry value (or `min`/`max` when given).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    /// Conditions; all must hold. Absent means always.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, String>,
    /// `perf.frame_generation` and `perf.upscaler` only: the method word the source reports,
    /// for example `lsfg`, `dlss`, `fsr`. One line, 1 to 32 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// `perf.upscaler` and `perf.render_scale` only: the announced choices, ascending for
    /// render scale. Replaces `values` (declaring both drops the entry). At most 8.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    /// The upscaling keys and `perf.low_latency` only: the value used when no store holds
    /// one. Must be an allowed value, else the entry is dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// `perf.render_scale` only: the sizes the source really renders at, `"<w>x<h>"`,
    /// ascending by height, at most 8. A malformed list drops only this field. Kept as a raw
    /// value so a wrong type cannot drop the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_sizes: Option<Value>,
}

/// One announced choice of `perf.upscaler` or `perf.render_scale` (sheet 2.8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub value: Value,
    /// One line, 1 to 24 characters. Absent: the registry label (upscaler) or none (step).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The keys that hold the upscaling rows.
pub const UPSCALING: [&str; 3] = ["perf.upscaling", "perf.upscaler", "perf.render_scale"];
/// The keys whose support may carry `default`: a stored value wins, then it, then the registry.
pub const SOURCE_DEFAULTS: [&str; 4] = [
    "perf.upscaling",
    "perf.upscaler",
    "perf.render_scale",
    "perf.low_latency",
];

fn next_launch() -> Restart {
    Restart::NextLaunch
}

/// Check source declarations independently and warn once for each dropped entry.
pub fn sanitize(mut map: BTreeMap<String, Support>) -> (BTreeMap<String, Support>, Vec<String>) {
    let mut warnings = Vec::new();
    map.retain(|key, support| {
        if support.render_sizes.is_some() && !render_sizes_valid(key, support) {
            support.render_sizes = None;
            warnings.push(format!("dropped render_sizes of {}", quoted(key)));
        }
        match strip_none(key, support).and_then(|()| check(key, support)) {
            Ok(()) => true,
            Err(reason) => {
                warnings.push(format!(
                    "dropped standard setting {}: {reason}",
                    quoted(key)
                ));
                false
            }
        }
    });
    (map, warnings)
}

/// Sheet 2.8 addendum: `perf.render_scale` only, 1 to 8 sizes ascending by height, 64..=8192.
fn render_sizes_valid(key: &str, support: &Support) -> bool {
    let Some(list) = support.render_sizes.as_ref().and_then(Value::as_array) else {
        return false;
    };
    let heights: Option<Vec<u32>> = list
        .iter()
        .map(|v| {
            let (w, h) = v.as_str()?.split_once('x')?;
            let dim = |s: &str| {
                s.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
                s.parse::<u32>().ok().filter(|n| (64..=8192).contains(n))
            };
            dim(w)?;
            dim(h)
        })
        .collect();
    key == "perf.render_scale"
        && (1..=8).contains(&list.len())
        && heights.is_some_and(|h| h.windows(2).all(|w| w[0] < w[1]))
}

/// `none` is the stored and wire form of off, never an announced upscaler.
fn strip_none(key: &str, support: &mut Support) -> Result<(), &'static str> {
    if key != "perf.upscaler" {
        return Ok(());
    }
    let declared = support.values.len() + support.choices.len();
    support.values.retain(|v| v != "none");
    support.choices.retain(|c| c.value != "none");
    if declared > 0 && support.values.is_empty() && support.choices.is_empty() {
        return Err("no upscaler");
    }
    Ok(())
}

fn check(key: &str, support: &Support) -> Result<(), &'static str> {
    if !KEYS.contains(&key) {
        return Err("unknown key");
    }
    if support.level == Level::Override && support.applier != Applier::Mygs {
        return Err("override requires the mygs applier");
    }
    if support.level == Level::Fixed && support.values.len() + support.choices.len() != 1 {
        return Err("fixed requires exactly one value");
    }
    if support.values.len() > 64 || !support.values.iter().all(|v| valid_value(key, v)) {
        return Err("bad values");
    }
    if support
        .min
        .zip(support.max)
        .is_some_and(|(min, max)| min > max)
    {
        return Err("bad bounds");
    }
    if support.requires.len() > 4
        || !support.requires.iter().all(|(key, value)| {
            matches!(
                (key.as_str(), value.as_str()),
                ("play", "local" | "stream")
                    | ("capture", "native" | "gamescope" | "layer" | "none")
            )
        })
    {
        return Err("bad requires");
    }
    if support.method.as_deref().is_some_and(|method| {
        !matches!(key, "perf.frame_generation" | "perf.upscaler") || !short_line(method, 32)
    }) {
        return Err("bad method");
    }
    if !support.choices.is_empty() {
        if !matches!(key, "perf.upscaler" | "perf.render_scale") || !support.values.is_empty() {
            return Err("bad choices");
        }
        let values: Vec<&Value> = support.choices.iter().map(|c| &c.value).collect();
        let ascending =
            key != "perf.render_scale" || values.windows(2).all(|w| w[0].as_u64() < w[1].as_u64());
        if values.len() > 8
            || !ascending
            || !values.iter().all(|v| valid_value(key, v))
            || (1..values.len()).any(|i| values[..i].contains(&values[i]))
            || !support
                .choices
                .iter()
                .all(|c| c.label.as_deref().is_none_or(|l| short_line(l, 24)))
        {
            return Err("bad choices");
        }
    }
    if let Some(default) = &support.default {
        let listed = |list: &mut dyn Iterator<Item = &Value>| {
            let mut list = list.peekable();
            list.peek().is_none() || list.any(|v| v == default)
        };
        if !SOURCE_DEFAULTS.contains(&key)
            || !valid_value(key, default)
            || !listed(&mut support.values.iter())
            || !listed(&mut support.choices.iter().map(|c| &c.value))
        {
            return Err("bad default");
        }
    }
    Ok(())
}

fn valid_value(key: &str, value: &Value) -> bool {
    match key {
        "display.resolution" => resolution_order(value).is_some(),
        "display.refresh_rate" if value.is_null() => true,
        "display.fps" | "display.refresh_rate" => {
            value.as_u64().is_some_and(|n| u32::try_from(n).is_ok())
        }
        "perf.render_scale" => value.as_u64().is_some_and(|n| (1..=100).contains(&n)),
        "display.vrr" | "display.hdr" | "perf.upscaling" => value.is_boolean(),
        "perf.upscaler" => matches!(value.as_str(), Some("none" | "fsr" | "dlss" | "xess")),
        "perf.low_latency" => matches!(value.as_str(), Some("off" | "on" | "boost")),
        "perf.frame_generation" => matches!(value.as_str(), Some("off" | "2x" | "3x" | "4x")),
        _ => false,
    }
}

fn resolution_order(value: &Value) -> Option<(u64, u32)> {
    let (width, height) = value.as_str()?.split_once('x')?;
    let dimension = |s: &str| {
        s.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
        s.parse::<std::num::NonZeroU32>()
            .ok()
            .map(std::num::NonZeroU32::get)
    };
    let (width, height) = (dimension(width)?, dimension(height)?);
    Some((u64::from(width) * u64::from(height), width))
}

/// Replace whole declarations key by key, with `over` taking precedence.
pub fn merge(
    base: &BTreeMap<String, Support>,
    over: &BTreeMap<String, Support>,
) -> BTreeMap<String, Support> {
    let mut merged = base.clone();
    merged.extend(
        over.iter()
            .map(|(key, support)| (key.clone(), support.clone())),
    );
    merged
}

/// Pick the value to send for a supported key (sheet 2.4).
pub fn clamp(key: &str, support: &Support, v: &Value) -> Option<Value> {
    match support.level {
        Level::Unsupported => return None,
        Level::Fixed => return support.values.first().cloned(),
        Level::Honoured | Level::Override => {}
    }
    if !valid_value(key, v) {
        return None;
    }
    // Automatic has no numeric refresh rate to clamp and is omitted at launch.
    if key == "display.refresh_rate" && v.is_null() {
        return Some(Value::Null);
    }

    let min = support.min.unwrap_or(i64::MIN);
    let max = support.max.unwrap_or(i64::MAX);
    let bounds = min..=max;
    if support.values.is_empty() {
        let Some(n) = v.as_i64() else {
            return Some(v.clone());
        };
        if bounds.is_empty() {
            return None;
        }
        let bounded = Value::from(n.clamp(min, max));
        return valid_value(key, &bounded).then_some(bounded);
    }
    let mut allowed = support.values.iter().filter(|value| {
        valid_value(key, value) && value.as_i64().is_none_or(|n| bounds.contains(&n))
    });
    if allowed.clone().any(|value| value == v) {
        return Some(v.clone());
    }
    if !ORDERED.contains(&key) {
        return allowed.next().cloned();
    }

    let order = |value: &Value| match key {
        "display.resolution" => resolution_order(value),
        _ => value.as_u64().map(|n| (n, 0)),
    };
    let mut target = order(v)?;
    // A fractional display mode (59.94 Hz) reaches here as 59: it means the 60 step, not 30.
    if matches!(key, "display.fps" | "display.refresh_rate")
        && allowed
            .clone()
            .any(|value| value.as_u64() == Some(target.0 + 1))
    {
        target.0 += 1;
    }
    let ranked = allowed
        .clone()
        .filter_map(|value| Some((order(value)?, value)));
    ranked
        .clone()
        .filter(|&(rank, _)| rank <= target)
        .max_by_key(|&(rank, _)| rank)
        .or_else(|| ranked.min_by_key(|&(rank, _)| rank))
        .map(|(_, value)| value.clone())
        .or_else(|| allowed.find(|value| value.is_null()).cloned())
}

/// What the source actually took, by registry key. Absent means not applied; unknown keys
/// are ignored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    #[serde(
        rename = "display.resolution",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub resolution: Option<String>,
    #[serde(
        rename = "display.fps",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fps: Option<u32>,
    #[serde(
        rename = "display.refresh_rate",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub refresh_rate: Option<u32>,
    #[serde(
        rename = "display.vrr",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub vrr: Option<bool>,
    #[serde(
        rename = "display.hdr",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub hdr: Option<bool>,
    #[serde(
        rename = "perf.upscaling",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub upscaling: Option<bool>,
    #[serde(
        rename = "perf.render_scale",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub render_scale: Option<u32>,
    #[serde(
        rename = "perf.upscaler",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub upscaler: Option<String>,
    #[serde(
        rename = "perf.low_latency",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub low_latency: Option<String>,
    #[serde(
        rename = "perf.frame_generation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub frame_generation: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn standard_merge_replaces_whole_entries() {
        let fps: Support = serde_json::from_value(serde_json::json!({
            "level": "honoured", "values": [120, 30, 60]
        }))
        .unwrap();
        let refused: Support =
            serde_json::from_value(serde_json::json!({"level": "unsupported"})).unwrap();
        let merged = merge(
            &BTreeMap::from([("display.fps".into(), fps)]),
            &BTreeMap::from([("display.fps".into(), refused.clone())]),
        );
        assert_eq!(merged["display.fps"], refused);
        assert_eq!(
            clamp(
                "display.fps",
                &merged["display.fps"],
                &serde_json::json!(90)
            ),
            None
        );
    }

    #[test]
    fn standard_clamp_uses_floor_then_smallest_or_first() {
        let fps: Support = serde_json::from_value(serde_json::json!({
            "level": "honoured", "values": [120, 30, 60]
        }))
        .unwrap();
        assert_eq!(
            clamp("display.fps", &fps, &serde_json::json!(90)),
            Some(serde_json::json!(60))
        );
        assert_eq!(
            clamp("display.fps", &fps, &serde_json::json!(25)),
            Some(serde_json::json!(30))
        );
        // A 59.94 Hz screen asks for 59 and a 119.88 Hz one for 119: the step just above.
        let astro: Support = serde_json::from_value(serde_json::json!({
            "level": "honoured", "values": [30, 60]
        }))
        .unwrap();
        assert_eq!(clamp("display.fps", &astro, &json!(59)), Some(json!(60)));
        assert_eq!(clamp("display.fps", &fps, &json!(119)), Some(json!(120)));
        assert_eq!(clamp("display.fps", &astro, &json!(58)), Some(json!(30)));
        for (key, support, input, expected) in [
            (
                "display.fps",
                json!({"level": "honoured", "min": 60, "max": 120}),
                json!(144),
                json!(120),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "min": 60, "max": 120}),
                json!(48),
                json!(60),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "min": 60, "max": 120}),
                json!(90),
                json!(90),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "values": [30, 60, 120], "min": 60}),
                json!(30),
                json!(60),
            ),
            (
                "display.refresh_rate",
                json!({"level": "honoured", "min": 60, "max": 120}),
                Value::Null,
                Value::Null,
            ),
            (
                "display.resolution",
                json!({"level": "honoured", "values": ["1440x1440", "1920x1080", "1600x1200"]}),
                json!("1800x1152"),
                json!("1440x1440"),
            ),
            (
                "display.resolution",
                json!({"level": "honoured", "values": ["1440x1440", "1920x1080"]}),
                json!("3840x2160"),
                json!("1920x1080"),
            ),
            (
                "display.resolution",
                json!({"level": "honoured", "values": ["4294967295x4294967295", "65536x65536"]}),
                json!("131072x131072"),
                json!("65536x65536"),
            ),
            (
                "display.hdr",
                json!({"level": "fixed", "values": [false]}),
                json!(true),
                json!(false),
            ),
            (
                "perf.upscaler",
                json!({"level": "honoured", "values": ["fsr", "none"]}),
                json!("dlss"),
                json!("fsr"),
            ),
        ] {
            let support = serde_json::from_value(support).unwrap();
            assert_eq!(
                clamp(key, &support, &input),
                Some(expected),
                "{key} {input}"
            );
        }
    }

    #[test]
    fn support_reads_the_sheet_defaults_and_writes_its_words() {
        let s: Support = serde_json::from_value(json!({"level": "override", "applier": "mygs",
            "requires": {"play": "local"}, "method": "lsfg"}))
        .unwrap();
        assert_eq!(s.live, Restart::NextLaunch);
        assert!(s.values.is_empty() && s.min.is_none() && s.max.is_none());
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({"level": "override", "live": "next_launch",
            "applier": "mygs", "requires": {"play": "local"}, "method": "lsfg"})
        );
        let fixed: Support =
            serde_json::from_value(json!({"level": "fixed", "values": [false]})).unwrap();
        assert_eq!(
            (fixed.applier, fixed.values),
            (Applier::Source, vec![json!(false)])
        );
        for (level, word) in [
            (Level::Honoured, "honoured"),
            (Level::Override, "override"),
            (Level::Fixed, "fixed"),
            (Level::Unsupported, "unsupported"),
        ] {
            assert_eq!(serde_json::to_value(level).unwrap(), json!(word));
        }
        assert!(serde_json::from_value::<Support>(json!({"level": "maybe"})).is_err());
        assert!(
            serde_json::from_value::<Support>(json!({"live": "live"})).is_err(),
            "level is required"
        );
    }

    #[test]
    fn applied_uses_the_registry_keys_and_ignores_others() {
        let a: Applied = serde_json::from_value(json!({"display.resolution": "2560x1440",
            "display.fps": 30, "display.hdr": false, "source.debug": true}))
        .unwrap();
        assert_eq!(
            a,
            Applied {
                resolution: Some("2560x1440".into()),
                fps: Some(30),
                hdr: Some(false),
                ..Applied::default()
            }
        );
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            json!({"display.resolution": "2560x1440", "display.fps": 30, "display.hdr": false})
        );
        assert_eq!(serde_json::to_value(Applied::default()).unwrap(), json!({}));
        assert!(serde_json::from_value::<Applied>(json!({"display.fps": "60"})).is_err());
        assert!(serde_json::from_value::<Applied>(json!({"display.fps": -1})).is_err());
        let all = Applied {
            resolution: Some("1x1".into()),
            fps: Some(1),
            refresh_rate: Some(1),
            vrr: Some(true),
            hdr: Some(true),
            upscaling: Some(false),
            render_scale: Some(1),
            upscaler: Some("none".into()),
            low_latency: Some("off".into()),
            frame_generation: Some("off".into()),
        };
        let mut keys: Vec<String> = serde_json::to_value(&all)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let mut want: Vec<String> = KEYS.iter().map(|k| k.to_string()).collect();
        keys.sort();
        want.sort();
        assert_eq!(keys, want, "one Applied field per standard key");
    }

    #[test]
    fn sanitize_checks_the_upscaling_declarations() {
        let declared: BTreeMap<String, Support> = serde_json::from_value(json!({
            "perf.upscaling": {"level": "honoured", "default": false},
            "perf.upscaler": {"level": "honoured", "values": ["dlss", "none"], "method": "dlss"},
            "perf.render_scale": {"level": "honoured", "choices": [
                {"value": 50, "label": "Performance"},
                {"value": 63, "label": "Balanced"},
                {"value": 87, "label": "Quality"}
            ], "default": 63}
        }))
        .unwrap();
        let (kept, warnings) = sanitize(declared);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(kept["perf.upscaler"].values, vec![json!("dlss")]);
        assert_eq!(
            kept["perf.render_scale"].choices[2].label.as_deref(),
            Some("Quality")
        );
        assert_eq!(
            serde_json::to_value(&kept["perf.render_scale"]).unwrap()["choices"][0],
            json!({"value": 50, "label": "Performance"})
        );

        for (key, support) in [
            (
                "perf.upscaler",
                json!({"level": "honoured", "values": ["none"]}),
            ),
            (
                "perf.upscaler",
                json!({"level": "honoured", "values": ["dlss"], "choices": [{"value": "fsr"}]}),
            ),
            (
                "perf.upscaler",
                json!({"level": "honoured", "choices": [{"value": "dlss"}, {"value": "dlss"}]}),
            ),
            (
                "perf.upscaler",
                json!({"level": "honoured", "choices": [{"value": "dlss", "label": ""}]}),
            ),
            (
                "perf.render_scale",
                json!({"level": "honoured", "choices": [{"value": 87}, {"value": 50}]}),
            ),
            (
                "perf.render_scale",
                json!({"level": "honoured", "choices": [{"value": 120}]}),
            ),
            (
                "perf.render_scale",
                json!({"level": "honoured", "choices": [{"value": 50}], "default": 63}),
            ),
            ("perf.upscaling", json!({"level": "honoured", "default": 1})),
            (
                "perf.low_latency",
                json!({"level": "honoured", "choices": [{"value": "on"}]}),
            ),
            ("display.hdr", json!({"level": "honoured", "default": true})),
        ] {
            let map = BTreeMap::from([(
                key.to_string(),
                serde_json::from_value(support.clone()).unwrap(),
            )]);
            let (kept, warnings) = sanitize(map);
            assert!(kept.is_empty() && warnings.len() == 1, "{key} {support}");
        }
        let sizes = json!(["1920x1080", "2432x1368", "3328x1872"]);
        let (kept, warnings) = sanitize(
            serde_json::from_value(json!({
                "perf.render_scale": {"level": "honoured", "render_sizes": sizes},
                "perf.low_latency": {"level": "honoured", "values": ["off", "on"], "default": "on"}
            }))
            .unwrap(),
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(kept["perf.render_scale"].render_sizes, Some(sizes));
        assert_eq!(kept["perf.low_latency"].default, Some(json!("on")));
        for bad in [
            json!(["2432x1368", "1920x1080"]),
            json!(["32x1080"]),
            json!(["1920x9000"]),
            json!(["1920x1080x2"]),
            json!([]),
            json!("1920x1080"),
            json!([1080]),
            json!(
                (1..=9)
                    .map(|n| format!("1920x{}", 1000 + n))
                    .collect::<Vec<_>>()
            ),
        ] {
            let (kept, warnings) = sanitize(BTreeMap::from([(
                "perf.render_scale".to_string(),
                serde_json::from_value(json!({"level": "honoured", "render_sizes": bad})).unwrap(),
            )]));
            assert_eq!(warnings.len(), 1, "{bad}");
            assert_eq!(
                kept["perf.render_scale"].render_sizes, None,
                "only the field goes"
            );
        }
        let (kept, _) = sanitize(BTreeMap::from([(
            "perf.upscaler".to_string(),
            serde_json::from_value(json!({"level": "honoured", "render_sizes": ["1920x1080"]}))
                .unwrap(),
        )]));
        assert_eq!(kept["perf.upscaler"].render_sizes, None);
        for low in [json!("max"), json!("boost")] {
            let (kept, _) = sanitize(BTreeMap::from([(
                "perf.low_latency".to_string(),
                serde_json::from_value(
                    json!({"level": "honoured", "values": ["off", "on"], "default": low}),
                )
                .unwrap(),
            )]));
            assert!(kept.is_empty(), "{low}");
        }

        let fixed: Support =
            serde_json::from_value(json!({"level": "fixed", "choices": [{"value": 67}]})).unwrap();
        assert!(
            sanitize(BTreeMap::from([("perf.render_scale".into(), fixed)]))
                .1
                .is_empty()
        );
    }

    #[test]
    fn the_key_lists_are_subsets_of_keys() {
        assert!(ORDERED.iter().chain(&ALWAYS_SENT).all(|k| KEYS.contains(k)));
        let mut unique = KEYS.to_vec();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), KEYS.len());
    }
}
