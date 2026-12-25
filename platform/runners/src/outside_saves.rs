//! Saves of a game's Windows setup outside its user folders: in Windows' own shared
//! folders and in a launcher's. A fresh setup of Wine or Proton has only empty folders there, so
//! a file came from the game, an installer or a launcher. All of it counts as saves but what is
//! surely none (`NO_SAVES`); no game is named here.
use super::*;

/// Where to look, below `drive_c`.
const PLACES: [&str; 4] = [
    "users/Public",
    "ProgramData",
    // Ubisoft Connect keeps the saves of its games beside itself; in a 32-bit setup it is
    // installed in the second one.
    "Program Files (x86)/Ubisoft/Ubisoft Game Launcher/savegames",
    "Program Files/Ubisoft/Ubisoft Game Launcher/savegames",
];

/// Folders below `drive_c` that never hold a save, each by its exact place.
const NO_SAVES: [&str; 7] = [
    // Windows Installer's copies of the installers it ran (Visual C++ and so on).
    "ProgramData/Package Cache",
    // Shortcuts to programs.
    "ProgramData/Microsoft/Windows/Start Menu",
    // The EA app's own settings, catalogue and logs; its games save in the user folder.
    "ProgramData/EA Desktop",
    // Logs of Origin and of EA's activation, which every game with it writes.
    "ProgramData/Origin/Logs",
    // Licence files of EA's copy protection.
    "ProgramData/Electronic Arts/EA Services/License",
    // Ubisoft Connect's download cache and its own updates.
    "ProgramData/Ubisoft/Ubisoft Game Launcher/cache",
    "ProgramData/Ubisoft/Ubisoft Game Launcher/patch",
];

/// In a game's kept saves and in a stopped reset, the folder that stands for `drive_c`. All of
/// it returns, also a place only another version of MyGS knows. Not hidden: the owner is shown
/// the kept saves to back them up.
pub(crate) const DRIVE: &str = "Windows drive C (MyGS)";

/// `drive/rel` when it and every folder on the way are real folders. A link is not followed:
/// removing the setup removes the link, never what it leads to.
fn real_place(drive: &Path, rel: &str) -> Result<Option<PathBuf>> {
    let mut at = drive.to_path_buf();
    for part in Path::new(rel).components() {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("A save folder cannot be read"),
        }
    }
    Ok(Some(at))
}

/// Whether `rel` (below `drive`) holds a file that may be a save. A folder that cannot be read
/// is an error, never "none".
fn holds_saves(drive: &Path, rel: &Path) -> Result<bool> {
    if NO_SAVES.iter().any(|place| Path::new(place) == rel) {
        return Ok(false);
    }
    let folder = fs::read_dir(drive.join(rel)).context("A save folder cannot be read")?;
    for entry in folder {
        let entry = entry?;
        let rel = rel.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if holds_saves(drive, &rel)? {
                return Ok(true);
            }
        } else if kind.is_file() && entry.metadata()?.len() > 0 && !shortcut(&rel) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A program's shortcut an installer put on every user's desktop.
fn shortcut(rel: &Path) -> bool {
    rel.starts_with("users/Public/Desktop")
        && rel
            .extension()
            .is_some_and(|ending| ending.eq_ignore_ascii_case("lnk"))
}

/// The places of the setup's `drive_c` (`drive`) that hold saves, below it.
pub(crate) fn places_with_saves(drive: &Path) -> Result<Vec<&'static str>> {
    let mut found = vec![];
    for place in PLACES {
        if real_place(drive, place)?.is_some() && holds_saves(drive, Path::new(place))? {
            found.push(place);
        }
    }
    Ok(found)
}

/// Removes what is surely no save, so it is not kept with the rest.
pub(crate) fn remove_no_saves(drive: &Path) -> Result<()> {
    for place in NO_SAVES {
        if let Some(folder) = real_place(drive, place)? {
            fs::remove_dir_all(folder)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn write(drive: &Path, rel: &str, text: &str) {
        let path = drive.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn only_files_that_may_be_saves_count() {
        let temp = tempfile::tempdir().unwrap();
        let drive = temp.path().join("drive_c");
        // As Proton and the installers of a real setup leave it.
        for folder in [
            "ProgramData/Microsoft/Windows/Templates",
            "users/Public/Documents",
            "Program Files (x86)/Ubisoft/Ubisoft Game Launcher/savegames/account",
        ] {
            fs::create_dir_all(drive.join(folder)).unwrap();
        }
        for file in [
            "ProgramData/Package Cache/{1}/vcredist_x64.exe",
            "ProgramData/Microsoft/Windows/Start Menu/Programs/EA.lnk",
            "ProgramData/EA Desktop/Logs/EADesktop.log",
            "ProgramData/EA Desktop/machine.ini",
            "ProgramData/Origin/Logs/Game_OnlineActivation_Log.html",
            "ProgramData/Electronic Arts/EA Services/License/1.dlf",
            "ProgramData/Ubisoft/Ubisoft Game Launcher/cache/a",
            "ProgramData/Ubisoft/Ubisoft Game Launcher/patch/b",
            "users/Public/Desktop/EA.LNK",
            "Program Files (x86)/Ubisoft/Ubisoft Game Launcher/upc.exe",
            "users/steamuser/AppData/save",
        ] {
            write(&drive, file, "x");
        }
        write(&drive, "ProgramData/Game/empty.upload", "");
        assert!(places_with_saves(&drive).unwrap().is_empty());

        for (file, place) in [
            ("users/Public/Documents/Game/slot0.sav", PLACES[0]),
            ("users/Public/Desktop/notes.txt", PLACES[0]),
            ("ProgramData/GAMEPROFILES/p1", PLACES[1]),
            ("ProgramData/Package Cache.sav", PLACES[1]),
            ("ProgramData/Ubisoft/Game/1.sav", PLACES[1]),
            ("ProgramData/Origin/Game/1.sav", PLACES[1]),
            (
                "Program Files (x86)/Ubisoft/Ubisoft Game Launcher/savegames/account/57/0.save",
                PLACES[2],
            ),
        ] {
            write(&drive, file, "progress");
            assert_eq!(places_with_saves(&drive).unwrap(), [place], "{file}");
            fs::remove_file(drive.join(file)).unwrap();
        }
    }

    #[test]
    fn links_are_not_followed_and_an_unreadable_folder_is_no_answer() {
        let temp = tempfile::tempdir().unwrap();
        let (drive, outside) = (temp.path().join("drive_c"), temp.path().join("outside"));
        write(&outside, "Documents/letter.txt", "home");
        fs::create_dir_all(drive.join("users/Public")).unwrap();
        for link in ["ProgramData", "users/Public/Documents"] {
            std::os::unix::fs::symlink(&outside, drive.join(link)).unwrap();
        }
        assert!(places_with_saves(&drive).unwrap().is_empty());

        let closed = drive.join("users/Public/Game");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway.
        if fs::read_dir(&closed).is_err() {
            assert!(places_with_saves(&drive).is_err());
        }
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    }
}
