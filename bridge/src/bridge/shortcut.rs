//! `shortcut.create {hostId, gameId, title, source}` -> `{ok, name}`: writes a desktop launcher
//! (`~/.local/share/applications/mygs-play-<hash>.desktop`) that opens MyGS with an
//! `mygs://play` link. The link names the member by its device id; the launcher holds no key.
use super::*;
use mygs_library::launch_link::LaunchLink;

pub(super) fn create(p: &Value) -> Result<Value> {
    let device = host(p);
    ensure!(
        device != "local",
        "Shortcuts are for games on another device"
    );
    let game = text(p, "gameId")?;
    let title = text(p, "title")?;
    let link = LaunchLink {
        host: device.to_owned(),
        source: p["source"].as_str().unwrap_or_default().to_owned(),
        game: game.to_owned(),
    };
    ensure!(
        LaunchLink::parse(&link.uri()).as_ref() == Some(&link),
        "invalid game ID"
    );
    let entry = desktop_entry(
        title,
        &crate::app::launcher_exec().map_err(anyhow::Error::msg)?,
        &link.uri(),
    );
    let dir = applications();
    std::fs::create_dir_all(&dir)?;
    let name = format!(
        "mygs-play-{}.desktop",
        &mygs_library::sha256_hex(&format!("{}:{}", link.host, link.game))[..16]
    );
    write_entry(&dir.join(&name), &entry)?;
    Ok(json!({"ok": true, "name": name}))
}

fn applications() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"))
        .join("applications")
}

fn write_entry(path: &Path, entry: &str) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("no folder")?)?;
    std::io::Write::write_all(&mut file, entry.as_bytes())?;
    file.as_file()
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    file.persist(path)?;
    Ok(())
}

/// Start at login and the game shortcuts of an AppImage install, when the app starts: an entry
/// that starts the copy of an earlier build, or an AppImage file that is gone, starts this
/// AppImage again. Every other entry and the rest of the file stay.
pub fn repoint_entries() {
    let Some(appimage) = crate::update::current_appimage() else {
        return;
    };
    let shortcuts = std::fs::read_dir(applications())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("mygs-play-") && name.ends_with(".desktop")
        })
        .map(|entry| entry.path());
    for path in std::iter::once(mygs_library::layout::autostart(&config())).chain(shortcuts) {
        if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let repointed = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|entry| match repointed(&entry, &appimage) {
                Some(entry) => write_entry(&path, &entry),
                None => Ok(()),
            });
        if let Err(error) = repointed {
            mygs_library::log::line("desktop", &format!("old entry not updated: {error:#}"));
        }
    }
}

/// `entry` with its old program replaced by `appimage`, or `None` when it needs no change.
fn repointed(entry: &str, appimage: &Path) -> Option<String> {
    let copies = quote(&format!(
        "{}/",
        home().join(crate::update::COPIES).display()
    ));
    let exec = entry.lines().find(|line| line.starts_with("Exec=\""))?;
    let (program, arguments) = exec["Exec=".len()..].split_once("\" ")?;
    // An escaped path is not the one on disk, so nothing is known about it.
    let gone = program.ends_with(".AppImage")
        && !program.contains(['\\', '%'])
        && !Path::new(&program[1..]).exists();
    (program.starts_with(copies.trim_end_matches('"')) || gone).then(|| {
        let exec_now = format!("Exec={} {arguments}", quote(&appimage.to_string_lossy()));
        entry.replacen(exec, &exec_now, 1)
    })
}

/// An `Exec` argument: quoted, escaped, and escaped again as a string value.
pub(crate) fn quote(arg: &str) -> String {
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c)
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    // String value escaping: each backslash written twice.
    out.replace('\\', "\\\\")
}

/// A desktop entry whose `Exec` quotes and escapes both arguments (Desktop Entry spec,
/// "The Exec key"): reserved characters are backslash-escaped inside double quotes, `%`
/// doubled, and the whole value escaped again as a string value.
pub(super) fn desktop_entry(title: &str, program: &Path, link: &str) -> String {
    let name: String = title
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('\\', "\\\\");
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={} {}\nIcon=app.mygs.desktop\nCategories=Game;\nTerminal=false\n",
        quote(&program.to_string_lossy()),
        quote(link)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_quotes_and_escapes_the_command() {
        let entry = desktop_entry(
            "Astro\nBot \\ 2",
            Path::new("/home/a b/$x/myclient"),
            "mygs://play?host=ab&source=my%20store&game=c\"d",
        );
        assert_eq!(
            entry,
            "[Desktop Entry]\nType=Application\nName=AstroBot \\\\ 2\n\
             Exec=\"/home/a b/\\\\$x/myclient\" \"mygs://play?host=ab&source=my%%20store&game=c\\\\\"d\"\n\
             Icon=app.mygs.desktop\nCategories=Game;\nTerminal=false\n"
        );
    }
}
