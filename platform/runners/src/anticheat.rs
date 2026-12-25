//! Steam's Proton anti-cheat runtimes (Easy Anti-Cheat and BattlEye), found in the
//! Steam libraries already on the host. Nothing is downloaded here: a missing runtime
//! is reported by the caller.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AntiCheat {
    EasyAntiCheat,
    BattlEye,
}
impl AntiCheat {
    pub const ALL: [Self; 2] = [Self::EasyAntiCheat, Self::BattlEye];
    /// The Steam app that ships the runtime.
    pub fn app_id(self) -> u32 {
        match self {
            Self::EasyAntiCheat => 1826330,
            Self::BattlEye => 1161040,
        }
    }
    /// The variable Proton reads to find the runtime.
    pub fn env_name(self) -> &'static str {
        match self {
            Self::EasyAntiCheat => "PROTON_EAC_RUNTIME",
            Self::BattlEye => "PROTON_BATTLEYE_RUNTIME",
        }
    }
    pub fn runtime_name(self) -> &'static str {
        match self {
            Self::EasyAntiCheat => "Proton EasyAntiCheat Runtime",
            Self::BattlEye => "Proton BattlEye Runtime",
        }
    }
    /// Which anti-cheat a game folder carries, from its well-known top-level names.
    /// ponytail: names only, so a game that hides its anti-cheat deeper is not detected;
    /// upgrade to the manifest's file list if that shows up.
    pub fn in_game_folder(directory: &Path) -> Vec<Self> {
        let Ok(entries) = fs::read_dir(directory) else {
            return Vec::new();
        };
        let (mut eac, mut battleye) = (false, false);
        for entry in entries.take(4096).flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            eac |= name.starts_with("easyanticheat");
            battleye |= name == "battleye" || name.starts_with("beservice");
        }
        [(eac, Self::EasyAntiCheat), (battleye, Self::BattlEye)]
            .into_iter()
            .filter_map(|(found, kind)| found.then_some(kind))
            .collect()
    }
}

/// `steamapps` folders of a Steam client root: its own and those its library list names.
pub fn steam_library_apps(steam_root: &Path) -> Vec<PathBuf> {
    let mut apps = vec![steam_root.join("steamapps")];
    let list = fs::File::open(steam_root.join("steamapps/libraryfolders.vdf"))
        .ok()
        .and_then(|file| {
            let mut text = String::new();
            file.take(1 << 20).read_to_string(&mut text).ok()?;
            Some(text)
        })
        .unwrap_or_default();
    for line in list.lines() {
        let mut words = line.split('"').skip(1).step_by(2);
        if words.next() == Some("path")
            && let Some(path) = words.next().map(|p| PathBuf::from(p.replace("\\\\", "\\")))
            && path.is_absolute()
            && !apps.contains(&path.join("steamapps"))
        {
            apps.push(path.join("steamapps"));
        }
    }
    apps
}

/// The installed runtime folder, from the Steam app manifest in any library. A manifest
/// that is not fully installed (`StateFlags` other than 4) does not count.
pub fn find_runtime(kind: AntiCheat, steam_root: &Path) -> Option<PathBuf> {
    steam_library_apps(steam_root).into_iter().find_map(|apps| {
        let manifest = fs::read_to_string(apps.join(format!("appmanifest_{}.acf", kind.app_id())))
            .ok()
            .filter(|m| m.len() < 1 << 20)?;
        let value = |key: &str| {
            manifest.lines().find_map(|line| {
                let mut words = line.split('"').skip(1).step_by(2);
                (words.next()?.eq_ignore_ascii_case(key))
                    .then(|| words.next().map(str::to_owned))?
            })
        };
        let folder = value("installdir").filter(|f| safe_id_like(f))?;
        (value("StateFlags")? == "4").then_some(())?;
        let path = apps.join("common").join(folder);
        path.is_dir().then_some(path)
    })
}

/// A folder name from a manifest: one component, no traversal.
fn safe_id_like(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\0']) && name != "." && name != ".."
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steam(apps: &Path, id: u32, folder: &str, flags: u16) {
        fs::create_dir_all(apps.join("common").join(folder)).unwrap();
        fs::write(
            apps.join(format!("appmanifest_{id}.acf")),
            format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"installdir\"\t\t\"{folder}\"\n}}\n"),
        )
        .unwrap();
    }

    #[test]
    fn finds_runtimes_in_the_main_and_in_another_library_but_not_a_partial_install() {
        let dir = tempfile::tempdir().unwrap();
        let (root, other) = (dir.path().join("Steam"), dir.path().join("games"));
        fs::create_dir_all(root.join("steamapps")).unwrap();
        fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
                root.display(),
                other.display()
            ),
        )
        .unwrap();
        assert_eq!(find_runtime(AntiCheat::EasyAntiCheat, &root), None);
        steam(
            &other.join("steamapps"),
            1826330,
            "Proton EasyAntiCheat Runtime",
            4,
        );
        assert_eq!(
            find_runtime(AntiCheat::EasyAntiCheat, &root),
            Some(other.join("steamapps/common/Proton EasyAntiCheat Runtime"))
        );
        steam(
            &root.join("steamapps"),
            1161040,
            "Proton BattlEye Runtime",
            1026,
        );
        assert_eq!(
            find_runtime(AntiCheat::BattlEye, &root),
            None,
            "still updating"
        );
        steam(&root.join("steamapps"), 1161040, "../escape", 4);
        assert_eq!(
            find_runtime(AntiCheat::BattlEye, &root),
            None,
            "unsafe folder"
        );
    }

    #[test]
    fn detects_the_anti_cheat_a_game_folder_carries() {
        let dir = tempfile::tempdir().unwrap();
        assert!(AntiCheat::in_game_folder(dir.path()).is_empty());
        fs::create_dir(dir.path().join("EasyAntiCheat")).unwrap();
        assert_eq!(
            AntiCheat::in_game_folder(dir.path()),
            [AntiCheat::EasyAntiCheat]
        );
        fs::write(dir.path().join("BEService_x64.exe"), "").unwrap();
        assert_eq!(AntiCheat::in_game_folder(dir.path()), AntiCheat::ALL);
    }
}
