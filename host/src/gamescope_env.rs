//! Environment a game gets inside a MyGS gamescope (stream or local display target).
use std::collections::BTreeMap;

/// Let Gamescope scale the fullscreen picture. When Wine scales it first, the Vulkan
/// reporting layer sees the size of Wine's output instead of the game's swapchain.
pub fn wine_fullscreen_for_size_report(
    game_env: &BTreeMap<String, String>,
) -> Option<(&'static str, &'static str)> {
    const DISABLE: &str = "WINE_DISABLE_FULLSCREEN_HACK";
    let wayland = ["PROTON_ENABLE_WAYLAND", "PROTON_USE_WAYLAND"]
        .iter()
        .any(|key| {
            game_env
                .get(*key)
                .is_some_and(|v| !v.is_empty() && v != "0")
        });
    let wine_scaling = ["WINE_FULLSCREEN_FSR", "WINE_FULLSCREEN_INTEGER_SCALING"]
        .iter()
        .any(|key| game_env.get(*key).is_some_and(|v| v != "0"));

    (!game_env.contains_key(DISABLE) && !wayland && !wine_scaling).then_some((DISABLE, "1"))
}

/// `program` run on the game's nested X display, with that display's authority and never the
/// host's.
pub fn display_command(
    program: &str,
    display: &mss_media::NestedDisplay,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(program);
    command.kill_on_drop(true).env("DISPLAY", &display.name);
    match &display.authority {
        Some(authority) => command.env("XAUTHORITY", authority),
        None => command.env_remove("XAUTHORITY"),
    };
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamescope_size_report_asks_wine_to_present_the_game_extent() {
        assert_eq!(
            wine_fullscreen_for_size_report(&BTreeMap::new()),
            Some(("WINE_DISABLE_FULLSCREEN_HACK", "1"))
        );
    }

    #[test]
    fn gamescope_size_report_respects_wine_presentation_choices() {
        for (key, value) in [
            ("WINE_DISABLE_FULLSCREEN_HACK", "0"),
            ("WINE_FULLSCREEN_FSR", "lite"),
            ("WINE_FULLSCREEN_INTEGER_SCALING", "1"),
            ("PROTON_ENABLE_WAYLAND", "1"),
            ("PROTON_USE_WAYLAND", "1"),
        ] {
            assert_eq!(
                wine_fullscreen_for_size_report(&BTreeMap::from([(key.into(), value.into())])),
                None,
                "{key}={value}"
            );
        }

        let env = BTreeMap::from([
            ("PROTON_ENABLE_WAYLAND".into(), "0".into()),
            ("WINE_FULLSCREEN_FSR".into(), "0".into()),
        ]);
        assert_eq!(
            wine_fullscreen_for_size_report(&env),
            Some(("WINE_DISABLE_FULLSCREEN_HACK", "1"))
        );
    }
}
