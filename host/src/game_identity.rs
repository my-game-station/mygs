//! A local game in the Streamscope window wears its own name and icon: Streamscope's
//! Wayland app_id, fallback title and process name, and a hidden desktop entry that maps the
//! app_id to the game's name and a themed icon of the same name. Streamscope saves the game
//! window's own icon into the user icon theme under that name; GNOME reloads a themed icon when
//! the theme changes, never one given by path.
use crate::host_library::InProcessLibrary;
use anyhow::{Context, Result};
use mss_session::Game;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The `applied` key carrying [`Identity`] from the daemon to `local-launch`. Local IPC only;
/// `take` removes it before the session plan is used.
pub(crate) const CONTEXT: &str = "_mygs_game_identity";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub title: String,
    /// The hidden desktop entry `local-launch` writes; it stays after the game ends.
    pub entry: PathBuf,
    /// The icon theme folder Streamscope saves the window's icon in; the icon stays after the game ends.
    pub icon_theme: PathBuf,
}

/// The game's Wayland app_id, desktop entry id and icon name. Game ids are 64 hex characters,
/// so it is always valid.
pub fn app_id(game_id: &str) -> String {
    format!("app.mygs.game.{game_id}")
}

/// The title without control characters, trimmed.
fn clean(title: &str) -> String {
    title
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

/// At most 15 bytes (the kernel's process name), cut on a character boundary.
fn process_name(title: &str) -> &str {
    let mut end = title.len().min(15);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    &title[..end]
}

/// A `string` or `localestring` value per the Desktop Entry spec. Control characters are
/// already gone, so only the backslash needs escaping.
fn entry_value(value: &str) -> String {
    value.replace('\\', "\\\\")
}

fn entry_text(game_id: &str, title: &str) -> String {
    let app = app_id(game_id);
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec=true\nIcon={app}\nNoDisplay=true\nTerminal=false\nStartupWMClass={app}\n",
        entry_value(&clean(title))
    )
}

fn identity_at(data_home: &Path, game_id: &str, title: &str) -> Identity {
    Identity {
        title: clean(title),
        entry: data_home.join(format!("applications/{}.desktop", app_id(game_id))),
        icon_theme: data_home.join("icons"),
    }
}

/// The daemon's half, for a local launch into Streamscope: the game's title and where its
/// entry and icon go. `None` when the library has no title for it.
pub async fn prepare(
    library: &InProcessLibrary,
    data_home: &Path,
    game_id: &str,
) -> Option<Identity> {
    let title = library.0.lock().await.local_launch_title(game_id)?;
    Some(identity_at(data_home, game_id, &title))
}

/// `local-launch`'s half: take the identity out of the session plan. The returned guard
/// removes only a temporary icon file Streamscope left (the entry and icon stay).
pub(crate) fn take(
    applied: &mut std::collections::BTreeMap<String, serde_json::Value>,
) -> Option<Worn> {
    serde_json::from_value(applied.remove(CONTEXT)?)
        .ok()
        .map(|identity| Worn(identity, None))
}

/// The identity of a running launch; dropping it keeps the entry and the saved icon for the next launch.
pub(crate) struct Worn(pub Identity, Option<String>);

impl Worn {
    /// Dress the Streamscope command in the game's identity and write the hidden desktop entry.
    /// Never fails the launch: a failed entry is one log line.
    pub(crate) fn dress(&mut self, game: &mut Game, game_id: &str) {
        let identity = &self.0;
        let title = clean(&identity.title);
        game.env
            .insert("MYGS_STREAMSCOPE_APP_ID".into(), app_id(game_id));
        if !title.is_empty() {
            game.env
                .insert("MYGS_STREAMSCOPE_TITLE".into(), title.clone());
            game.env
                .insert("MYGS_STREAMSCOPE_NAME".into(), process_name(&title).into());
        }
        if let Err(e) = write_entry(&identity.entry, &entry_text(game_id, &title)) {
            mygs_library::log::line("host", &format!("game identity: entry not written: {e:#}"));
            return;
        }
        game.env.insert(
            "MYGS_STREAMSCOPE_ICON_THEME".into(),
            identity.icon_theme.to_string_lossy().into_owned(),
        );
        self.1 = Some(app_id(game_id));
    }

    /// The icons Streamscope saved: `hicolor/*/apps/<app_id>.png` and any `.tmp` it left.
    fn saved_icons(&self) -> Vec<PathBuf> {
        let Some(app) = &self.1 else {
            return Vec::new();
        };
        let names = [format!("{app}.png"), format!("{app}.png.tmp")];
        std::fs::read_dir(self.0.icon_theme.join("hicolor"))
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|size| names.iter().map(move |n| size.path().join("apps").join(n)))
            .filter(|path| path.symlink_metadata().is_ok())
            .collect()
    }
}

impl Drop for Worn {
    /// The entry and the saved icon stay: a desktop that indexes entries late (KDE's
    /// ksycoca) then already knows the game when its window opens next time, and the icon shows
    /// from the first frame. Only a temporary file Streamscope left is removed.
    fn drop(&mut self) {
        for path in self
            .saved_icons()
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "tmp"))
        {
            if let Err(e) = std::fs::remove_file(path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                mygs_library::log::line("host", &format!("game identity: not removed: {e}"));
            }
        }
    }
}

/// Atomic, through a folder opened without following links; an existing folder's mode stays.
fn write_entry(path: &Path, text: &str) -> Result<()> {
    use std::os::fd::AsRawFd;
    let root = path.parent().context("desktop entry has no folder")?;
    let directory = mygs_runners::create_directory_no_symlinks(root)?;
    let anchored = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
    let mut file = tempfile::NamedTempFile::new_in(&anchored)?;
    file.write_all(text.as_bytes())?;
    file.persist(anchored.join(path.file_name().context("desktop entry has no name")?))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const ID: &str = "0000000000000000000000000000000000000000000000000000000000000001";

    #[test]
    fn entry_text_escapes_the_name_and_names_the_themed_icon() {
        let text = entry_text(ID, " Half\\Life\n2\t");
        assert_eq!(
            text,
            format!(
                "[Desktop Entry]\nType=Application\nName=Half\\\\Life2\nExec=true\nIcon=app.mygs.game.{ID}\nNoDisplay=true\nTerminal=false\nStartupWMClass=app.mygs.game.{ID}\n"
            )
        );
        assert_eq!(app_id(ID).len(), 78);
        assert_eq!(process_name("ÄÄÄÄÄÄÄÄ"), "ÄÄÄÄÄÄÄ");
        assert_eq!(process_name("Short"), "Short");
    }

    #[test]
    fn the_entry_and_saved_icon_stay_for_the_next_launch() {
        let home = tempfile::tempdir().unwrap();
        let apps = home.path().join("applications");
        std::fs::create_dir(&apps).unwrap();
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        let identity = identity_at(home.path(), ID, "Game\u{7}");
        assert_eq!(identity.title, "Game");
        let mut applied = std::collections::BTreeMap::new();
        applied.insert(CONTEXT.into(), serde_json::to_value(&identity).unwrap());
        let mut worn = take(&mut applied).unwrap();
        assert!(applied.is_empty());
        let mut game: Game = serde_json::from_value(
            serde_json::json!({"id": ID, "name": "Game", "executable": "/usr/bin/true"}),
        )
        .unwrap();
        worn.dress(&mut game, ID);
        assert_eq!(game.env["MYGS_STREAMSCOPE_APP_ID"], app_id(ID));
        assert_eq!(game.env["MYGS_STREAMSCOPE_TITLE"], "Game");
        assert_eq!(game.env["MYGS_STREAMSCOPE_NAME"], "Game");
        let theme = home.path().join("icons");
        assert_eq!(
            game.env["MYGS_STREAMSCOPE_ICON_THEME"],
            theme.to_string_lossy()
        );
        let text = std::fs::read_to_string(&identity.entry).unwrap();
        assert!(
            text.contains(&format!("Icon=app.mygs.game.{ID}\n")),
            "{text}"
        );
        // The applications folder keeps its mode.
        assert_eq!(apps.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        // What Streamscope leaves: its icon, a stray temp file; another game's icon stays.
        let sized = theme.join("hicolor/32x32/apps");
        std::fs::create_dir_all(&sized).unwrap();
        let saved = sized.join(format!("app.mygs.game.{ID}.png"));
        let stray = sized.join(format!("app.mygs.game.{ID}.png.tmp"));
        let other = sized.join("app.mygs.game.other.png");
        for path in [&saved, &stray, &other] {
            std::fs::write(path, b"x").unwrap();
        }
        drop(worn);
        // The entry and the icon stay for the next launch; only the temporary file goes.
        assert!(identity.entry.exists() && saved.exists() && !stray.exists() && other.exists());
    }

    #[test]
    fn a_symlinked_applications_folder_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), home.path().join("applications")).unwrap();
        let entry = home
            .path()
            .join(format!("applications/app.mygs.game.{ID}.desktop"));
        assert!(write_entry(&entry, "x").is_err());
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }
}
