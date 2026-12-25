//! Standard settings support for one launch route, shared by page reads and launch planning.

use mygs_library::settings_registry;
use mygs_page::standard::{
    self, ALWAYS_SENT, Applied, Applier, Choice, KEYS, Level, Support, UPSCALING,
};
use mygs_page::{Description, Restart};
use mygs_runners::standard::{Capture, Runner, support};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub(super) struct StandardContext {
    pub play: Play,
    pub capture: Capture,
    pub runner: Option<Runner>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Play {
    Local,
    Stream,
}

fn compatibility_support() -> Support {
    Support {
        level: Level::Honoured,
        live: Restart::NextLaunch,
        applier: Applier::Source,
        values: Vec::new(),
        min: None,
        max: None,
        requires: BTreeMap::new(),
        method: None,
        choices: Vec::new(),
        default: None,
        render_sizes: None,
    }
}

pub(super) fn evaluated(
    page: &Description,
    context: &StandardContext,
) -> BTreeMap<String, Support> {
    let handlers = support(context.runner.unwrap_or(Runner::Native), context.capture);
    let mut rows = if context.runner.is_some() {
        standard::merge(&handlers, &page.standard)
    } else {
        page.standard.clone()
    };
    for key in ALWAYS_SENT {
        rows.entry(key.into()).or_insert_with(compatibility_support);
    }
    rows.entry("perf.frame_generation".into())
        .or_insert_with(|| Support {
            level: Level::Override,
            applier: Applier::Mygs,
            requires: BTreeMap::from([("play".into(), "local".into())]),
            method: Some("lsfg".into()),
            ..compatibility_support()
        });

    upscaling_rows(&mut rows);

    let play = match context.play {
        Play::Local => "local",
        Play::Stream => "stream",
    };
    let capture = match context.capture {
        Capture::Gamescope => "gamescope",
        Capture::None => "none",
    };
    rows.retain(|key, row| {
        if row.level == Level::Unsupported
            || (key == "display.refresh_rate" && context.play != Play::Local)
            || !row
                .requires
                .iter()
                .all(|(name, value)| match name.as_str() {
                    "play" => value == play,
                    "capture" => value == capture,
                    _ => false,
                })
        {
            return false;
        }
        if row.applier == Applier::Mygs {
            let Some(handler) = handlers.get(key) else {
                return false;
            };
            // Local extensions show their own window. Only the layer environment can be
            // applied by MyGS on that path. Streamed Gamescope settings use the session config.
            if (context.runner.is_none()
                && context.capture == Capture::None
                && key != "perf.frame_generation")
                || row
                    .method
                    .as_ref()
                    .is_some_and(|method| Some(method) != handler.method.as_ref())
            {
                return false;
            }
        }
        if key == "display.hdr"
            || (context.capture == Capture::Gamescope
                && matches!(key.as_str(), "display.resolution" | "display.fps"))
        {
            row.live = Restart::NextLaunch;
        }
        true
    });
    if !rows.contains_key("perf.upscaler") {
        rows.retain(|key, _| !UPSCALING.contains(&key.as_str()));
    }
    rows
}

/// Sheet 2.8: the three upscaling rows exist together, only while an upscaler is offered.
fn upscaling_rows(rows: &mut BTreeMap<String, Support>) {
    let offered = rows.get("perf.upscaler").is_some_and(|row| {
        row.level != Level::Unsupported
            && ((row.values.is_empty() && row.choices.is_empty())
                || row
                    .values
                    .iter()
                    .chain(row.choices.iter().map(|c| &c.value))
                    .any(|v| v != "none"))
    });
    if !offered {
        for key in UPSCALING {
            rows.remove(key);
        }
        return;
    }
    let upscaler = rows.get_mut("perf.upscaler").expect("checked above");
    if upscaler.values.is_empty() {
        upscaler.values = upscaler.choices.iter().map(|c| c.value.clone()).collect();
    }
    upscaler.values.retain(|v| v != "none");
    let synthesized = Support {
        live: upscaler.live,
        applier: upscaler.applier,
        ..compatibility_support()
    };
    rows.entry("perf.upscaling".into())
        .or_insert_with(|| synthesized.clone());
    let scale = rows
        .entry("perf.render_scale".into())
        .or_insert(synthesized);
    if scale.choices.is_empty() && scale.values.is_empty() {
        // Nothing listed: the registry's fallback steps with their names, without Native and
        // supersampling (Gamescope's, chosen in Settings).
        let definition = settings_registry::find("perf.render_scale").expect("registry row");
        scale.choices = definition
            .values
            .iter()
            .filter(|c| c.value.as_u64().is_some_and(|scale| scale < 100))
            .map(|c| Choice {
                value: c.value.clone(),
                label: Some(c.label.clone()),
            })
            .collect();
    }
    if scale.values.is_empty() {
        scale.values = scale.choices.iter().map(|c| c.value.clone()).collect();
    } else if scale.level != Level::Fixed && scale.values.iter().any(|v| v != 100) {
        // The old shape listed Native as a step; Off is what renders at 100 % now.
        scale.values.retain(|v| v != 100);
    }
}

/// Sheet 2.8 value rules for one launch: `resolved` holds null where no store holds a key.
/// Returns whether upscaling is off, whose values bypass the clamp.
fn upscaling_values(rows: &BTreeMap<String, Support>, resolved: &mut Map<String, Value>) -> bool {
    // A live edit names only the keys it changes; it keeps its values as they are.
    let (Some(switch), Some(upscaler), true) = (
        rows.get("perf.upscaling"),
        rows.get("perf.upscaler"),
        resolved.contains_key("perf.upscaling"),
    ) else {
        return false;
    };
    let steps = rows
        .get("perf.render_scale")
        .map_or(&[][..], |s| &s.values[..]);
    let step_default = rows
        .get("perf.render_scale")
        .and_then(|s| s.default.clone());
    let held = |key: &str| resolved.get(key).filter(|v| !v.is_null()).cloned();
    let chosen_upscaler = held("perf.upscaler").filter(|v| v != "none");
    let on = held("perf.upscaling")
        .and_then(|v| v.as_bool())
        .or(chosen_upscaler.as_ref().map(|_| true))
        .or(switch.default.as_ref().and_then(Value::as_bool))
        .unwrap_or(false);
    let (name, step) = if on {
        let allowed: Vec<Value> = if upscaler.values.is_empty() {
            ["dlss", "fsr", "xess"].map(Value::from).to_vec()
        } else {
            upscaler.values.clone()
        };
        let name = chosen_upscaler
            .filter(|v| allowed.contains(v))
            .or_else(|| upscaler.default.clone())
            .unwrap_or_else(|| allowed[0].clone());
        let step = held("perf.render_scale")
            .filter(|v| v != 100 || steps.contains(v))
            .or(step_default)
            .or_else(|| steps.get(steps.len().saturating_sub(1) / 2).cloned())
            .unwrap_or_else(|| Value::from(100));
        (name, step)
    } else {
        (Value::from("none"), Value::from(100))
    };
    resolved.insert("perf.upscaling".into(), Value::Bool(on));
    resolved.insert("perf.upscaler".into(), name);
    resolved.insert("perf.render_scale".into(), step);
    !on
}

/// Replace the support on a served copy. Launch planning keeps the raw source form.
pub(super) fn merge(page: &mut Description, context: &StandardContext) {
    page.standard = evaluated(page, context);
}

/// Resolve the same support for launch. `resolved` contains registry keys and bare values.
pub(super) fn effective(
    page: &Description,
    resolved: &Map<String, Value>,
    context: &StandardContext,
) -> (BTreeMap<String, Value>, Applied) {
    let rows = evaluated(page, context);
    let mut resolved = resolved.clone();
    let off = upscaling_values(&rows, &mut resolved);
    // Sheet 2.8 addendum: an unset low latency takes the source default, then the registry's.
    if let Some(value) = resolved.get_mut("perf.low_latency").filter(|v| v.is_null()) {
        *value = rows
            .get("perf.low_latency")
            .and_then(|row| row.default.clone())
            .or_else(|| settings_registry::find("perf.low_latency").map(|d| d.default.clone()))
            .unwrap_or(Value::Null);
    }
    let mut source = BTreeMap::new();
    let mut mygs = Map::new();
    for key in KEYS {
        let Some(value) = resolved.get(key) else {
            continue;
        };
        let Some(definition) = settings_registry::find(key) else {
            continue;
        };
        let always = ALWAYS_SENT.contains(&key);
        let row = rows.get(key);
        if (!always && row.is_none())
            || (key == "display.resolution" && value.as_str() == Some("current"))
        {
            continue;
        }
        let Some(requested) = definition.check(value) else {
            continue;
        };
        // Supersampling is Gamescope's (`launch_standard::game_render`); the source keeps its default.
        if key == "perf.render_scale" && requested.as_u64().is_some_and(|scale| scale > 100) {
            continue;
        }
        let bypass = off && matches!(key, "perf.upscaler" | "perf.render_scale");
        let picked = row
            .and_then(|row| {
                if bypass {
                    Some(requested.clone())
                } else {
                    standard::clamp(key, row, &requested)
                }
            })
            .filter(|value| key != "display.resolution" || value.as_str() != Some("current"))
            .and_then(|value| definition.check(&value));
        let applier = row.map(|row| row.applier);
        match picked {
            Some(value) if !value.is_null() => {
                if applier == Some(Applier::Mygs) {
                    mygs.insert(key.into(), value.clone());
                }
                if always || applier == Some(Applier::Source) {
                    source.insert(key.into(), value);
                }
            }
            None if always => {
                source.insert(key.into(), requested);
            }
            _ => {}
        }
    }
    let mygs = serde_json::from_value(Value::Object(mygs))
        .expect("validated standard settings match the typed applied fields");
    (source, mygs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_page::{Description, Restart};
    use mygs_runners::standard::{Capture, Runner};
    use serde_json::json;

    #[test]
    fn standard_effective_splits_source_and_mygs_values() {
        let page: Description = serde_json::from_value(json!({
            "standard": {
                "display.resolution": {"level": "fixed", "values": ["1280x720"]},
                "display.fps": {"level": "override", "applier": "mygs", "values": [30, 60, 120]},
                "display.hdr": {"level": "unsupported"},
                "display.refresh_rate": {"level": "honoured"},
                "display.vrr": {"level": "unsupported"},
                "perf.render_scale": {"level": "honoured", "applier": "mygs"},
                "perf.upscaler": {"level": "honoured", "values": ["fsr"]},
                "perf.frame_generation": {"level": "unsupported"}
            }
        }))
        .unwrap();
        let context = StandardContext {
            play: Play::Local,
            capture: Capture::None,
            runner: Some(Runner::Native),
        };
        let resolved = json!({
            "display.resolution": "1920x1080", "display.fps": 90,
            "display.hdr": false, "display.refresh_rate": null, "display.vrr": true,
            "perf.render_scale": 67, "perf.upscaler": "dlss", "perf.low_latency": "on",
            "perf.frame_generation": "2x"
        });
        let mut resolved = resolved.as_object().unwrap().clone();
        let (source, mygs) = effective(&page, &resolved, &context);
        assert_eq!(
            source,
            serde_json::from_value(json!({
                "display.resolution": "1280x720", "display.fps": 60, "display.hdr": false,
                "perf.upscaler": "fsr"
            }))
            .unwrap()
        );
        assert_eq!(
            serde_json::to_value(&mygs).unwrap(),
            json!({"display.fps": 60})
        );

        resolved.insert("display.resolution".into(), json!("current"));
        let (source, mygs) = effective(&page, &resolved, &context);
        assert!(!source.contains_key("display.resolution"));
        assert_eq!(mygs.resolution, None);

        let page: Description = serde_json::from_value(json!({
            "standard": {
                "display.resolution": {"level": "honoured", "live": "live"},
                "display.fps": {"level": "honoured", "live": "live"},
                "display.hdr": {"level": "honoured", "live": "live"}
            }
        }))
        .unwrap();
        for (capture, play, live) in [
            (Capture::None, Play::Local, Restart::Live),
            (Capture::Gamescope, Play::Stream, Restart::NextLaunch),
        ] {
            let mut served = page.clone();
            merge(
                &mut served,
                &StandardContext {
                    play,
                    capture,
                    runner: None,
                },
            );
            assert_eq!(served.standard["display.resolution"].live, live);
            assert_eq!(served.standard["display.fps"].live, live);
            assert_eq!(served.standard["display.hdr"].live, Restart::NextLaunch);
        }
    }

    fn astroport() -> Description {
        serde_json::from_value(json!({"standard": {
            "perf.upscaling": {"level": "honoured", "default": false},
            "perf.upscaler": {"level": "honoured", "values": ["dlss"], "method": "dlss"},
            "perf.render_scale": {"level": "honoured", "choices": [
                {"value": 50, "label": "Performance"},
                {"value": 63, "label": "Balanced"},
                {"value": 87, "label": "Quality"}
            ], "default": 63}
        }}))
        .unwrap()
    }

    fn plan(page: &Description, stored: Value) -> BTreeMap<String, Value> {
        let context = StandardContext {
            play: Play::Local,
            capture: Capture::None,
            runner: None,
        };
        let mut resolved = json!({
            "display.resolution": "3840x2160", "display.fps": 60, "display.hdr": false,
            "perf.upscaling": null, "perf.upscaler": null, "perf.render_scale": null
        })
        .as_object()
        .unwrap()
        .clone();
        resolved.extend(stored.as_object().unwrap().clone());
        let (source, _) = effective(page, &resolved, &context);
        source
            .into_iter()
            .filter(|(key, _)| key.starts_with("perf."))
            .collect()
    }

    #[test]
    fn upscaling_values_follow_the_switch() {
        let page = astroport();
        let on = |scale: Value| json!({"perf.upscaling": true, "perf.upscaler": "dlss", "perf.render_scale": scale});
        let off =
            json!({"perf.upscaling": false, "perf.upscaler": "none", "perf.render_scale": 100});
        for (stored, want) in [
            (json!({}), off.clone()),
            (json!({"perf.upscaling": true}), on(json!(63))),
            (
                json!({"perf.upscaling": true, "perf.render_scale": 87}),
                on(json!(87)),
            ),
            // Not a step: the nearest lower one; a stored 100 is not chosen.
            (
                json!({"perf.upscaling": true, "perf.render_scale": 70}),
                on(json!(63)),
            ),
            (
                json!({"perf.upscaling": true, "perf.render_scale": 100}),
                on(json!(63)),
            ),
            // An old choice of upscaler keeps upscaling on; turning off keeps the others.
            (
                json!({"perf.upscaler": "fsr", "perf.render_scale": 50}),
                on(json!(50)),
            ),
            (
                json!({"perf.upscaling": false, "perf.upscaler": "dlss", "perf.render_scale": 87}),
                off.clone(),
            ),
        ] {
            assert_eq!(
                serde_json::to_value(plan(&page, stored.clone())).unwrap(),
                want,
                "{stored}"
            );
        }

        let mut no_default = page.clone();
        no_default
            .standard
            .get_mut("perf.render_scale")
            .unwrap()
            .default = None;
        assert_eq!(
            plan(&no_default, json!({"perf.upscaling": true}))["perf.render_scale"],
            63,
            "the middle step"
        );
    }

    #[test]
    fn low_latency_takes_the_stored_value_then_the_source_default() {
        let page: Description = serde_json::from_value(json!({"standard": {
            "perf.low_latency": {"level": "honoured", "default": "on"}
        }}))
        .unwrap();
        let low = |page: &Description, stored: Value| {
            plan(page, json!({ "perf.low_latency": stored }))
                .get("perf.low_latency")
                .cloned()
        };
        assert_eq!(low(&page, Value::Null), Some(json!("on")));
        assert_eq!(low(&page, json!("boost")), Some(json!("boost")));
        let plain: Description = serde_json::from_value(json!({"standard": {
            "perf.low_latency": {"level": "honoured"}
        }}))
        .unwrap();
        assert_eq!(low(&plain, Value::Null), Some(json!("off")));
    }

    #[test]
    fn upscaling_rows_exist_only_with_an_upscaler() {
        let context = StandardContext {
            play: Play::Local,
            capture: Capture::None,
            runner: None,
        };
        let served = evaluated(&astroport(), &context);
        assert_eq!(
            served["perf.render_scale"].values,
            [json!(50), json!(63), json!(87)]
        );
        assert_eq!(
            served["perf.render_scale"].choices[1].label.as_deref(),
            Some("Balanced")
        );

        for page in [
            json!({"standard": {}}),
            json!({"standard": {"perf.upscaling": {"level": "honoured"},
                "perf.render_scale": {"level": "honoured"}}}),
            json!({"standard": {"perf.upscaler": {"level": "unsupported"},
                "perf.render_scale": {"level": "honoured"}}}),
        ] {
            let page: Description = serde_json::from_value(page).unwrap();
            let served = evaluated(&page, &context);
            assert!(
                UPSCALING.iter().all(|key| !served.contains_key(*key)),
                "{served:?}"
            );
            assert!(plan(&page, json!({"perf.upscaling": true})).is_empty());
        }

        // The old shape: the switch and the fallback steps are synthesized.
        let old: Description = serde_json::from_value(json!({"standard": {
            "perf.upscaler": {"level": "honoured", "live": "live", "values": ["fsr", "none"]}
        }}))
        .unwrap();
        let served = evaluated(&old, &context);
        assert_eq!(served["perf.upscaling"].live, Restart::Live);
        assert_eq!(
            served["perf.render_scale"].values,
            [33, 50, 59, 67, 77].map(Value::from)
        );
        assert_eq!(
            served["perf.render_scale"].choices[0].label.as_deref(),
            Some("Ultra performance")
        );
        assert_eq!(served["perf.upscaler"].values, [json!("fsr")]);
        let plain: Description = serde_json::from_value(json!({"standard": {
            "perf.upscaler": {"level": "honoured"},
            "perf.render_scale": {"level": "honoured", "values": [67, 100]}
        }}))
        .unwrap();
        let served = evaluated(&plain, &context);
        assert_eq!(served["perf.render_scale"].values, [json!(67)]);
        assert!(served["perf.render_scale"].choices.is_empty());
        assert_eq!(
            serde_json::to_value(plan(&plain, json!({"perf.upscaler": "xess"}))).unwrap(),
            json!({"perf.upscaling": true, "perf.upscaler": "xess", "perf.render_scale": 67})
        );
    }
}
