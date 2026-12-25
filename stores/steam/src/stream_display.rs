//! Native Steam display defaults for individual titles under Gamescope.

use mss_session::Game;

/// Returns whether the title is one of them, so its window keeps `width` x `height`.
pub fn apply_gamescope_defaults(game: &mut Game, width: u32, height: u32) -> bool {
    if game.env.get("SteamAppId").map(String::as_str) != Some("437920")
        || game
            .executable
            .file_name()
            .is_none_or(|name| name != "TrickyTowers.x86")
    {
        return false;
    }

    // Unity 5.5 can clamp Xwayland fullscreen to 0×0. Match the compositor's
    // size in windowed mode so the entire game window fills the stream.
    for (flag, value) in [
        ("-screen-width", width.to_string()),
        ("-screen-height", height.to_string()),
        ("-screen-fullscreen", "0".into()),
    ] {
        if !game.args.iter().any(|arg| arg == flag) {
            game.args.extend([flag.into(), value]);
        }
    }
    // The game changes to a multisampled drawable after initialization.
    // NVIDIA GLX rejects Unity's context on that drawable. Mesa can render it
    // in software while Gamescope capture and encoding keep using the GPU.
    if !game.env.contains_key("__GLX_VENDOR_LIBRARY_NAME")
        && !game.env.contains_key("LIBGL_ALWAYS_SOFTWARE")
    {
        game.env
            .insert("__GLX_VENDOR_LIBRARY_NAME".into(), "mesa".into());
        game.env
            .insert("LIBGL_ALWAYS_SOFTWARE".into(), "true".into());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tricky_towers() -> Game {
        Game {
            process_visibility: Default::default(),
            id: "fixture".into(),
            name: "Fixture".into(),
            executable: "/games/TrickyTowers.x86".into(),
            args: vec!["-logFile".into(), "/fixture/game.log".into()],
            cwd: None,
            env: [("SteamAppId".into(), "437920".into())].into(),
        }
    }

    #[test]
    fn tricky_towers_uses_the_stream_size_and_a_compatible_glx_context() {
        let mut game = tricky_towers();
        assert!(apply_gamescope_defaults(&mut game, 1600, 900));
        assert_eq!(
            game.args,
            [
                "-logFile",
                "/fixture/game.log",
                "-screen-width",
                "1600",
                "-screen-height",
                "900",
                "-screen-fullscreen",
                "0",
            ]
        );
        assert_eq!(game.env["__GLX_VENDOR_LIBRARY_NAME"], "mesa");
        assert_eq!(game.env["LIBGL_ALWAYS_SOFTWARE"], "true");
    }

    #[test]
    fn tricky_towers_keeps_explicit_rendering_options() {
        let mut game = tricky_towers();
        game.args.extend(["-screen-fullscreen".into(), "1".into()]);
        game.env
            .insert("__GLX_VENDOR_LIBRARY_NAME".into(), "nvidia".into());
        apply_gamescope_defaults(&mut game, 1280, 720);
        assert_eq!(
            game.args
                .iter()
                .filter(|arg| *arg == "-screen-fullscreen")
                .count(),
            1
        );
        assert_eq!(game.args[3], "1");
        assert_eq!(game.env["__GLX_VENDOR_LIBRARY_NAME"], "nvidia");
        assert!(!game.env.contains_key("LIBGL_ALWAYS_SOFTWARE"));
    }

    #[test]
    fn other_apps_and_proton_recipes_keep_their_launch_arguments() {
        let mut other = tricky_towers();
        other.env.insert("SteamAppId".into(), "620".into());
        let mut proton = tricky_towers();
        proton.executable = "/tools/proton".into();
        for mut game in [other, proton] {
            let before = game.clone();
            assert!(!apply_gamescope_defaults(&mut game, 1280, 720));
            assert_eq!(game.args, before.args);
            assert_eq!(game.env, before.env);
        }
    }
}
