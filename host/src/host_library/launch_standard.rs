//! Registry values and standard output for one launch recipe.
use super::super::page_standard::{Play, StandardContext, effective, evaluated};
use crate::host_daemon::settings_control::{GameRef, Roots as SettingsRoots, read_layers};
use crate::resolver::{LaunchRequest, ResolveError, ResolvedLaunch, SessionPlan};
use anyhow::{Result, ensure};
use mss_session::Game;
use mygs_library::settings_registry;
use mygs_page::Description;
use mygs_page::standard::{Applied, Applier, KEYS, SOURCE_DEFAULTS};
use mygs_runners::standard::{Capture, Injection, Runner, inject, lsfg_layer_installed};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, path::Path};

pub(super) fn standard_context(
    request: &LaunchRequest<'_>,
    session: &SessionPlan,
    runner: Option<Runner>,
) -> StandardContext {
    StandardContext {
        play: if request.local {
            Play::Local
        } else {
            Play::Stream
        },
        capture: session.standard_capture(request.local),
        runner,
    }
}

pub(super) fn launch_values(
    roots: &SettingsRoots,
    request: &LaunchRequest<'_>,
) -> Map<String, Value> {
    let (width, height, fps) = match request.target {
        Some(target) => (target.width, target.height, target.fps),
        None => {
            let direct = roots.profile.join("host.json");
            let config = if direct.is_file() {
                direct
            } else {
                roots.profile.join("native/host.json")
            };
            let video = crate::HostConfig::load(&config).unwrap_or_default().video;
            (video.width, video.height, video.fps)
        }
    };
    let resolution = json!(format!("{width}x{height}"));
    let mut device = Map::from_iter([
        ("display.resolution".into(), resolution.clone()),
        (
            "display.fps".into(),
            json!(if request.local { fps } else { fps.min(240) }),
        ),
    ]);
    if let Some(target) = request.target {
        if let Some(offer) = target.quality {
            device.insert("display.hdr".into(), json!(offer.hdr));
        }
        if request.local {
            if let Some(rate) = target.refresh_rate {
                device.insert("display.refresh_rate".into(), json!(rate));
            }
            if let Some(vrr) = target.vrr {
                device.insert("display.vrr".into(), json!(vrr));
            }
        }
    }
    let game = GameRef {
        id: request.game_id.into(),
        ..Default::default()
    };
    let layers = read_layers(roots, Some(&game), request.local, None, &device);
    KEYS.into_iter()
        .map(|key| {
            let def = settings_registry::find(key).expect("standard keys are registry definitions");
            let resolved = settings_registry::resolve(def, &layers);
            let mut value = resolved.value;
            // Sheet 2.8 tells a stored value from an unset one where a source default applies.
            if SOURCE_DEFAULTS.contains(&key)
                && resolved.source == settings_registry::Source::Default
            {
                value = Value::Null;
            }
            // Follow the game starts at this device's size.
            if key == "display.resolution" && (value == "current" || value == "auto") {
                value = resolution.clone();
            }
            (key.into(), value)
        })
        .collect()
}

/// The owner's per-game frame generation, game rate multiple and supersampling for a stream.
/// An unset multiplier takes the owner's own lsfg-vk `LSFGVK_MULTIPLIER` from the game's
/// environment; render quality above 100 % supersamples only while upscaling is on.
pub(super) fn game_render(
    roots: &SettingsRoots,
    request: &LaunchRequest<'_>,
    env: &BTreeMap<String, String>,
) -> mss_media::GameRender {
    let reference = GameRef {
        id: request.game_id.into(),
        ..Default::default()
    };
    let layers = read_layers(roots, Some(&reference), false, None, &Map::new());
    let value = |key: &str| {
        let def = settings_registry::find(key).expect("game render keys are registry definitions");
        let resolved = settings_registry::resolve(def, &layers);
        (resolved.value.as_u64().map(|n| n as u32), resolved.source)
    };
    let detected = env
        .get("LSFGVK_MULTIPLIER")
        .and_then(|text| text.parse::<u32>().ok())
        .filter(|n| (2..=4).contains(n));
    let frame_generation = match value("display.frame_generation_multiplier") {
        (_, settings_registry::Source::Default) => detected.unwrap_or(1),
        (stored, _) => stored.unwrap_or(1),
    };
    let upscaling = settings_registry::resolve(
        settings_registry::find("perf.upscaling").expect("registry row"),
        &layers,
    )
    .value
        == true;
    mss_media::GameRender {
        frame_generation,
        fps_multiple: value("display.game_fps_multiple").0.unwrap_or(1),
        scale: value("perf.render_scale")
            .0
            .filter(|scale| upscaling && *scale > 100)
            .unwrap_or(100),
        screen: None,
    }
}

pub(super) fn recipe_runner(game: &Game) -> Runner {
    let program = game.executable.file_name().and_then(|name| name.to_str());
    match program {
        Some("steam" | "steam.sh") => Runner::Native,
        Some("proton" | "umu-run" | "wine" | "wine64") => Runner::Proton,
        // Wine and UMU may be installed under custom executable names.
        _ if game.env.contains_key("MYGS_RUNNER_BINDING") => Runner::Proton,
        _ => Runner::Native,
    }
}

pub(super) fn checked_injection(
    values: &Applied,
    runner: Runner,
    capture: Capture,
    layer_dirs: &[&Path],
) -> Result<Injection> {
    if values
        .frame_generation
        .as_deref()
        .is_some_and(|value| value != "off")
    {
        ensure!(lsfg_layer_installed(layer_dirs), ResolveError::Unsupported);
    }
    Ok(inject(values, runner, capture))
}

pub(super) fn launch_injection(
    roots: &SettingsRoots,
    values: &Applied,
    context: &StandardContext,
) -> Result<Injection> {
    let user = roots.data.join("vulkan/implicit_layer.d");
    checked_injection(
        values,
        context.runner.unwrap_or(Runner::Native),
        context.capture,
        &[
            &user,
            Path::new("/usr/share/vulkan/implicit_layer.d"),
            Path::new("/etc/vulkan/implicit_layer.d"),
        ],
    )
}

pub(super) fn apply_injection(launch: &mut ResolvedLaunch, injection: Injection) {
    launch.game.env.extend(injection.env);
    launch.session.gamescope_args = injection.gamescope_args;
}

pub(super) fn store_standard(
    mut launch: ResolvedLaunch,
    roots: &SettingsRoots,
    request: &LaunchRequest<'_>,
    resolved: &Map<String, Value>,
) -> Result<ResolvedLaunch> {
    let context = standard_context(request, &launch.session, Some(recipe_runner(&launch.game)));
    let (display, mygs) = effective(&Description::default(), resolved, &context);
    launch.session.standard_output = output(&display, &mygs, &Applied::default())?;
    let injection = launch_injection(roots, &mygs, &context)?;
    apply_injection(&mut launch, injection);
    Ok(launch)
}

pub(super) fn source_locks_mode(
    page: &Description,
    context: &StandardContext,
    sent: &BTreeMap<String, Value>,
    applied: &Applied,
) -> bool {
    let rows = evaluated(page, context);
    applied.resolution.is_some()
        || applied.fps.is_some()
        || ["display.resolution", "display.fps"]
            .into_iter()
            .any(|key| {
                sent.contains_key(key)
                    && rows
                        .get(key)
                        .is_some_and(|row| row.applier == Applier::Source)
            })
}

pub(super) fn output(
    sent: &BTreeMap<String, Value>,
    mygs: &Applied,
    applied: &Applied,
) -> Result<Applied> {
    let mut values: Map<String, Value> = sent.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    values.extend(serde_json::from_value::<Map<String, Value>>(
        serde_json::to_value(mygs)?,
    )?);
    values.extend(serde_json::from_value::<Map<String, Value>>(
        serde_json::to_value(applied)?,
    )?);
    Ok(serde_json::from_value(Value::Object(values))?)
}

pub(super) fn validate_source_mode(applied: &Applied, request: &LaunchRequest<'_>) -> Result<()> {
    if request.local {
        if let Some(resolution) = &applied.resolution {
            let (width, height) = crate::applied_dimensions(resolution)?;
            ensure!(
                [width, height]
                    .into_iter()
                    .all(|n| (64..=8192).contains(&n) && n.is_multiple_of(2)),
                "invalid local source resolution"
            );
        }
        ensure!(
            applied.fps.is_none_or(|fps| (30..=360).contains(&fps)),
            "invalid local source FPS"
        );
        ensure!(
            applied
                .refresh_rate
                .is_none_or(|rate| (30..=360).contains(&rate)),
            "invalid local source refresh rate"
        );
    } else {
        crate::StreamTarget::applied_session_config(&crate::HostConfig::default(), applied)?;
    }
    Ok(())
}
