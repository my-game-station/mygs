//! Games that number only the controllers present when they start. The Linux player of
//! Unity 5 and older gives a controller that arrives later the number of the last one
//! present at start, so it replaces that player (measured with Tricky Towers, Unity 5.5.1p3,
//! 19 November 2026: pads added mid-game were each "Assigning joystick 6" after six at
//! start). For such a game the host creates every player's controller before the game
//! starts (`Controllers::reserve_seats`). Newer Unity versions are not known to need it.
use std::path::Path;

/// True for a native Linux Unity player of version 5 or older in `game_dir`: a
/// `<Name>.x86` or `<Name>.x86_64` beside `<Name>_Data` whose data names the version.
pub fn needs_reserved_pads(game_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(game_dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix("_Data") else {
            return false;
        };
        let native = ["x86", "x86_64"]
            .iter()
            .any(|arch| game_dir.join(format!("{stem}.{arch}")).is_file());
        native
            && ["globalgamemanagers", "mainData"]
                .iter()
                .any(|file| unity_major(&entry.path().join(file)).is_some_and(|major| major <= 5))
    })
}

/// The major version in a Unity data file's header ("5.5.1p3" gives 5; "2019.4.1f1" 2019).
fn unity_major(data: &Path) -> Option<u32> {
    use std::io::Read;
    let mut head = [0u8; 128];
    let read = std::fs::File::open(data).ok()?.read(&mut head).ok()?;
    head[..read]
        .split(|&b| b == 0)
        .filter_map(|run| std::str::from_utf8(run).ok())
        .find_map(|text| {
            let mut parts = text.splitn(3, '.');
            let major: u32 = parts.next()?.parse().ok()?;
            let minor = parts.next()?;
            let rest = parts.next()?;
            (minor.bytes().all(|b| b.is_ascii_digit())
                && rest.starts_with(|c: char| c.is_ascii_digit())
                && rest.contains(['a', 'b', 'f', 'p']))
            .then_some(major)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(dir: &Path, binary: &str, data_file: &str, version: &str) {
        std::fs::write(dir.join(binary), b"\x7fELF").unwrap();
        std::fs::create_dir(dir.join("Game_Data")).unwrap();
        let mut header = vec![
            0u8, 0, 4, 143, 0, 16, 59, 236, 0, 0, 0, 17, 0, 0, 16, 0, 0, 0, 0, 0,
        ];
        header.extend_from_slice(version.as_bytes());
        header.extend_from_slice(&[0, 17, 0, 0]);
        std::fs::write(dir.join("Game_Data").join(data_file), header).unwrap();
    }

    #[test]
    fn a_native_unity_5_player_needs_its_pads_at_start() {
        let dir = tempfile::tempdir().unwrap();
        game(dir.path(), "Game.x86", "globalgamemanagers", "5.5.1p3");
        assert!(needs_reserved_pads(dir.path()));
        let old = tempfile::tempdir().unwrap();
        game(old.path(), "Game.x86_64", "mainData", "4.6.9f1");
        assert!(needs_reserved_pads(old.path()));
    }

    #[test]
    fn newer_unity_windows_builds_and_other_games_do_not() {
        let newer = tempfile::tempdir().unwrap();
        game(
            newer.path(),
            "Game.x86_64",
            "globalgamemanagers",
            "2019.4.40f1",
        );
        assert!(!needs_reserved_pads(newer.path()));
        // A Windows player under Proton reads controllers through Wine, not this code.
        let windows = tempfile::tempdir().unwrap();
        game(windows.path(), "Game.exe", "globalgamemanagers", "5.5.1p3");
        assert!(!needs_reserved_pads(windows.path()));
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("game"), b"\x7fELF").unwrap();
        assert!(!needs_reserved_pads(other.path()));
        assert!(!needs_reserved_pads(Path::new("/nonexistent")));
    }
}
