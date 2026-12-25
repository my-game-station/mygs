//! Standard settings applied by MyGS when building a launch.

use mygs_page::Restart;
use mygs_page::standard::{Applied, Applier, Level, Support};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

/// How the game runs, as far as standard settings care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    Native,
    Proton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    Gamescope,
    /// Local play without streaming capture, even with a Gamescope wrapper.
    None,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Injection {
    pub gamescope_args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
enum Apply {
    LaunchPath,
    FrameLimit,
    AdaptiveSync,
    Lsfg,
}

// The local wrapper handles resolution. Gamescope streaming uses the negotiated session
// config for resolution, FPS and HDR. Both runners use the same rows.
static MATRIX: &[(Capture, &str, Level, Apply)] = &[
    (
        Capture::None,
        "display.resolution",
        Level::Override,
        Apply::LaunchPath,
    ),
    (
        Capture::None,
        "display.fps",
        Level::Override,
        Apply::FrameLimit,
    ),
    (
        Capture::None,
        "display.vrr",
        Level::Override,
        Apply::AdaptiveSync,
    ),
    (
        Capture::None,
        "perf.frame_generation",
        Level::Override,
        Apply::Lsfg,
    ),
    (
        Capture::Gamescope,
        "display.resolution",
        Level::Override,
        Apply::LaunchPath,
    ),
    (
        Capture::Gamescope,
        "display.fps",
        Level::Override,
        Apply::LaunchPath,
    ),
    (
        Capture::Gamescope,
        "display.hdr",
        Level::Honoured,
        Apply::LaunchPath,
    ),
];

const LSFG_VALUES: [(&str, Option<&str>); 4] = [
    ("off", None),
    ("2x", Some("2")),
    ("3x", Some("3")),
    ("4x", Some("4")),
];
const LSFG_LAYER_NAME: &str = "VK_LAYER_LSFGVK_frame_generation";

fn rows(_runner: Runner, capture: Capture) -> impl Iterator<Item = (&'static str, Level, Apply)> {
    MATRIX
        .iter()
        .filter_map(move |&(route, key, level, apply)| {
            (route == capture).then_some((key, level, apply))
        })
}

/// What MyGS can apply for this launch route. Source declarations take precedence.
pub fn support(runner: Runner, capture: Capture) -> BTreeMap<String, Support> {
    rows(runner, capture)
        .map(|(key, level, apply)| {
            let mut row = Support {
                level,
                live: Restart::NextLaunch,
                applier: Applier::Mygs,
                values: Vec::new(),
                min: None,
                max: None,
                requires: BTreeMap::new(),
                method: None,
                choices: Vec::new(),
                default: None,
                render_sizes: None,
            };
            if matches!(apply, Apply::Lsfg) {
                row.values = LSFG_VALUES
                    .iter()
                    .map(|&(value, _)| Value::from(value))
                    .collect();
                row.requires.insert("play".into(), "local".into());
                row.method = Some("lsfg".into());
            }
            (key.into(), row)
        })
        .collect()
}

/// Build Gamescope arguments and game environment for already clamped values.
pub fn inject(values: &Applied, runner: Runner, capture: Capture) -> Injection {
    let mut injection = Injection::default();
    for (_, _, apply) in rows(runner, capture) {
        match apply {
            Apply::FrameLimit => {
                if let Some(fps) = values.fps {
                    injection
                        .gamescope_args
                        .extend(["--framerate-limit".into(), fps.to_string()]);
                }
            }
            Apply::AdaptiveSync => {
                if values.vrr == Some(true) {
                    injection.gamescope_args.push("--adaptive-sync".into());
                }
            }
            Apply::Lsfg => {
                // Off and absent leave the owner's own lsfg-vk profiles in effect.
                let multiplier = LSFG_VALUES
                    .iter()
                    .find(|&&(value, _)| values.frame_generation.as_deref() == Some(value))
                    .and_then(|&(_, multiplier)| multiplier);
                if let Some(multiplier) = multiplier {
                    injection.env.insert("LSFGVK_ENV".into(), "1".into());
                    injection
                        .env
                        .insert("LSFGVK_MULTIPLIER".into(), multiplier.into());
                }
            }
            Apply::LaunchPath => {}
        }
    }
    injection
}

/// Look for the lsfg-vk layer name in Vulkan manifests in the given directories.
pub fn lsfg_layer_installed(dirs: &[&Path]) -> bool {
    dirs.iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json") && path.is_file())
        .filter_map(|path| fs::read(path).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .any(|manifest| manifest["layer"]["name"].as_str() == Some(LSFG_LAYER_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn standard_injection_matches_support_for_every_route() {
        let routes: [(Capture, &[(&str, Level)]); 2] = [
            (
                Capture::None,
                &[
                    ("display.fps", Level::Override),
                    ("display.resolution", Level::Override),
                    ("display.vrr", Level::Override),
                    ("perf.frame_generation", Level::Override),
                ],
            ),
            (
                Capture::Gamescope,
                &[
                    ("display.fps", Level::Override),
                    ("display.hdr", Level::Honoured),
                    ("display.resolution", Level::Override),
                ],
            ),
        ];
        let values = Applied {
            resolution: Some("1920x1080".into()),
            fps: Some(120),
            refresh_rate: Some(144),
            vrr: Some(true),
            hdr: Some(true),
            upscaling: Some(true),
            render_scale: Some(67),
            upscaler: Some("fsr".into()),
            low_latency: Some("on".into()),
            frame_generation: Some("3x".into()),
        };

        for (capture, expected) in routes {
            assert_eq!(
                support(Runner::Native, capture),
                support(Runner::Proton, capture)
            );
            for runner in [Runner::Native, Runner::Proton] {
                let map = support(runner, capture);
                let rows: Vec<_> = map
                    .iter()
                    .map(|(key, row)| (key.as_str(), row.level))
                    .collect();
                assert_eq!(rows, expected, "{runner:?} / {capture:?}");
                assert!(
                    map.values()
                        .all(|row| row.applier == Applier::Mygs && row.live == Restart::NextLaunch)
                );
                assert_eq!(map.contains_key("display.vrr"), capture == Capture::None);
                assert!(!map.contains_key("display.refresh_rate"));
                let injection = inject(&values, runner, capture);
                if capture == Capture::None {
                    let frame_generation = &map["perf.frame_generation"];
                    assert_eq!(
                        frame_generation.values,
                        [json!("off"), json!("2x"), json!("3x"), json!("4x")]
                    );
                    assert_eq!(frame_generation.method.as_deref(), Some("lsfg"));
                    assert_eq!(
                        frame_generation.requires,
                        BTreeMap::from([("play".into(), "local".into())])
                    );
                } else {
                    assert!(injection.gamescope_args.is_empty());
                    assert!(injection.env.is_empty());
                }
            }
        }
    }

    #[test]
    fn standard_local_frame_generation_injects_the_multiplier_and_off_state() {
        for value in [None, Some("off")] {
            let values = Applied {
                frame_generation: value.map(str::to_owned),
                ..Applied::default()
            };
            assert!(
                inject(&values, Runner::Native, Capture::None)
                    .env
                    .is_empty()
            );
        }

        for (value, multiplier) in [("2x", "2"), ("3x", "3"), ("4x", "4")] {
            let values = Applied {
                frame_generation: Some(value.into()),
                ..Applied::default()
            };
            for runner in [Runner::Native, Runner::Proton] {
                assert_eq!(
                    inject(&values, runner, Capture::None).env,
                    BTreeMap::from([
                        ("LSFGVK_ENV".into(), "1".into()),
                        ("LSFGVK_MULTIPLIER".into(), multiplier.into()),
                    ])
                );
                assert!(inject(&values, runner, Capture::Gamescope).env.is_empty());
            }
        }
    }

    #[test]
    fn standard_injection_keeps_flags_and_values_in_separate_arguments() {
        let mut values = Applied {
            fps: Some(120),
            vrr: Some(true),
            ..Applied::default()
        };
        let local = inject(&values, Runner::Native, Capture::None);
        assert_eq!(
            local.gamescope_args,
            ["--framerate-limit", "120", "--adaptive-sync"]
        );
        assert!(local.env.keys().all(|key| !key.starts_with("MYGS_")));
        assert!(
            inject(&values, Runner::Native, Capture::Gamescope)
                .gamescope_args
                .is_empty()
        );

        values.vrr = Some(false);
        assert_eq!(
            inject(&values, Runner::Native, Capture::None).gamescope_args,
            ["--framerate-limit", "120"]
        );
    }

    #[test]
    fn standard_lsfg_layer_is_found_by_its_manifest_name() {
        let dir = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("arbitrary.json");
        let lsfg = r#"{"layer":{"name":"VK_LAYER_LSFGVK_frame_generation"}}"#;
        fs::write(&manifest, lsfg).unwrap();
        assert!(lsfg_layer_installed(&[empty.path(), dir.path()]));
        assert!(!lsfg_layer_installed(&[empty.path()]));

        fs::write(dir.path().join("not-a-manifest.txt"), lsfg).unwrap();
        fs::write(dir.path().join("malformed.json"), "{").unwrap();
        fs::write(
            &manifest,
            r#"{"layer":{"name":"VK_LAYER_OTHER","description":"VK_LAYER_LSFGVK_frame_generation"}}"#,
        )
        .unwrap();
        assert!(!lsfg_layer_installed(&[dir.path()]));
    }
}
