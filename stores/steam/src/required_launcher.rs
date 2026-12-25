//! Store launchers a Steam game starts by itself, found from the installed copy's local files
//! only. Ubisoft Connect in Steam mode asks the Steam client for `SteamClient023`; while
//! the installed core does not export it, such a game needs the official Steam app.
use crate::OwnedGame;
use std::io::Read;

/// The interface version Ubisoft Connect asks the Steam client for.
pub const STEAM_CLIENT: &str = "SteamClient023";

/// One launcher's local markers; any one of them is enough.
struct Marker {
    /// The launcher's name, for the log.
    launcher: &'static str,
    /// A launch argument in Steam's recipe (case is ignored).
    arg: &'static str,
    /// Text in one of the game's Steam install scripts (lower case).
    script: &'static str,
    /// A file the launcher leaves in the game folder.
    file: &'static str,
}

/// EA or Rockstar markers go here once a game shows them.
const MARKERS: &[Marker] = &[Marker {
    launcher: "ubisoft",
    arg: "-uplay_steam_mode",
    script: "ubisoftconnectinstaller.exe",
    file: "uplay_install.state",
}];

/// The launcher the installed copy starts by itself, if any.
pub fn required(game: &OwnedGame) -> Option<&'static str> {
    let args: Vec<&String> = game.launch.iter().flat_map(|launch| &launch.args).collect();
    let scripts: Vec<String> = game
        .install_path
        .iter()
        .flat_map(|install| game.install_scripts.iter().map(move |s| install.join(s)))
        .filter_map(|path| {
            let mut text = String::new();
            // Install scripts are a few kilobytes; a larger file is read only in part.
            std::fs::File::open(path)
                .ok()?
                .take(1024 * 1024)
                .read_to_string(&mut text)
                .ok()?;
            Some(text.to_ascii_lowercase())
        })
        .collect();
    MARKERS
        .iter()
        .find(|marker| {
            args.iter().any(|arg| arg.eq_ignore_ascii_case(marker.arg))
                || scripts.iter().any(|script| script.contains(marker.script))
                || game
                    .install_path
                    .as_ref()
                    .is_some_and(|install| install.join(marker.file).is_file())
        })
        .map(|marker| marker.launcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(install: &std::path::Path, args: &[&str]) -> OwnedGame {
        OwnedGame {
            app_id: "4315530".into(),
            installed: true,
            install_path: Some(install.into()),
            launch: Some(crate::Launch {
                executable: install.join("Game.exe"),
                args: args.iter().map(|arg| arg.to_string()).collect(),
                cwd: install.into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn each_ubisoft_marker_finds_the_launcher_and_none_finds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let plain = game(dir.path(), &["-windowed"]);
        assert_eq!(required(&plain), None);
        // Rayman Origins Enhanced Edition's recipe, 11 December 2026.
        let steam_mode = game(
            dir.path(),
            &["-uplay_steam_mode", "-upc_ucs_mode", "-Alternative_ID=1"],
        );
        assert_eq!(required(&steam_mode), Some("ubisoft"));
        // Its install script installs Ubisoft Connect.
        let mut scripted = plain.clone();
        scripted.install_scripts = vec!["install_script_4315530.vdf".into()];
        assert_eq!(required(&scripted), None, "a listed script that is missing");
        std::fs::write(
            dir.path().join("install_script_4315530.vdf"),
            br#""InstallScript" { "Run Process" { "Uplay_steam_installer" { "HasRunKey" "HKEY_CURRENT_USER\\Software\\Ubisoft\\Launcher" "Process 1" "%INSTALLDIR%\\UbisoftConnectInstaller.exe" "Command 1" "/S" } } }"#,
        )
        .unwrap();
        assert_eq!(required(&scripted), Some("ubisoft"));
        // A registry step naming Ubisoft's key alone (Rayman Legends Retold) is no marker.
        std::fs::write(
            dir.path().join("install_script_4315530.vdf"),
            br#""InstallScript" { "Registry" { "HKEY_CURRENT_USER\\SOFTWARE\\Ubisoft\\Launcher\\Installs\\99999" { "string" { } } } }"#,
        )
        .unwrap();
        assert_eq!(required(&scripted), None);
        std::fs::write(dir.path().join("uplay_install.state"), b"").unwrap();
        assert_eq!(required(&plain), Some("ubisoft"));
    }
}
