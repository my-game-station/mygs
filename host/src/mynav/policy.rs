//! Follow Valve Proton's default_compat_config at launch. Read literal app-id
//! lists only. Never import or execute a compatibility tool to discover policy.
use mss_session::Game;
use std::{io::Read, os::unix::fs::OpenOptionsExt, path::Path};

#[derive(Debug, PartialEq)]
pub(super) enum Mode {
    Excluded,
    Supported,
    Full,
}

fn script_flag(script: &str, id: &str) -> Option<Mode> {
    let mut lines = script
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim_end())
        .filter(|line| !line.is_empty())
        .peekable();
    let mut mode = None;
    while let Some(line) = lines.next() {
        let Some(first) = line.trim_start().strip_prefix("if appid in [") else {
            continue;
        };
        let indent = line.len() - line.trim_start().len();
        let mut ids = String::new();
        let mut part = first;
        let inline = loop {
            if let Some((last, tail)) = part.split_once("]:") {
                ids.push_str(last);
                break tail;
            }
            ids.push_str(part);
            ids.push('\n');
            let Some(next) = lines.next_if(|s| !s.trim_start().starts_with("if ")) else {
                break "";
            };
            part = next;
        };
        let applies = !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
            && ids.split(',').map(str::trim).any(|entry| {
                ['"', '\''].into_iter().any(|quote| {
                    entry
                        .strip_prefix(quote)
                        .and_then(|s| s.strip_suffix(quote))
                        == Some(id)
                })
            });
        // Stop at the dedent, even if the next block tests something other than appid.
        let body =
            std::iter::from_fn(|| lines.next_if(|s| s.len() - s.trim_start().len() > indent));
        for statement in std::iter::once(inline)
            .chain(body)
            .flat_map(|s| s.split(';'))
        {
            let flag = match statement.trim() {
                "ret.add(\"noxalia\")" | "ret.add('noxalia')" => Mode::Excluded,
                "ret.add(\"xalia\")" | "ret.add('xalia')" => Mode::Full,
                _ => continue,
            };
            if applies && flag == Mode::Excluded {
                return Some(flag);
            }
            if applies {
                mode = Some(flag);
            } else {
                mode.get_or_insert(Mode::Supported);
            }
        }
    }
    mode
}

fn script_path(game: &Game) -> Option<std::path::PathBuf> {
    if let Some(dir) = game.env.get("PROTONPATH").filter(|s| !s.is_empty()) {
        // UMU resolves names itself and may download a tool. Never guess from the host cwd.
        let dir = Path::new(dir);
        return dir.is_absolute().then(|| dir.join("proton"));
    }
    let argv = std::iter::once(game.executable.as_path()).chain(game.args.iter().map(Path::new));
    for path in argv {
        if path.file_name().is_some_and(|n| n == "umu-run") {
            break;
        }
        if path.is_absolute() && path.file_name().is_some_and(|n| n == "proton") {
            return Some(path.to_owned());
        }
    }
    let binding: mygs_runners::RunnerBinding =
        serde_json::from_str(game.env.get("MYGS_RUNNER_BINDING")?).ok()?;
    (binding.kind == mygs_runners::RunnerKind::Proton && binding.path.is_absolute())
        .then_some(binding.path)
}

fn read(game: &Game) -> Option<Mode> {
    let env = &game.env;
    let path = script_path(game)?;
    let mut script = String::new();
    // An invalid runtime (including a named pipe) must not hold up launch.
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 2 * 1024 * 1024 {
        return None;
    }
    file.take(2 * 1024 * 1024)
        .read_to_string(&mut script)
        .ok()?;
    let id = ["STEAM_COMPAT_APP_ID", "SteamAppId", "SteamGameId", "GAMEID"]
        .iter()
        .find_map(|key| env.get(*key).filter(|v| !v.is_empty()))
        .map_or("", |s| s.strip_prefix("umu-").unwrap_or(s));
    script_flag(&script, id)
}

// Proton lets cmdlineappend values contain escaped commas. Text inside
// such an argument must never opt a game into generic navigation.
fn has_flag(config: &str, flag: &str) -> bool {
    let mut continued = false;
    for token in config.split(',') {
        if !continued && token == flag {
            return true;
        }
        continued = (continued || token.starts_with("cmdlineappend:"))
            && token.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1;
    }
    false
}

fn resolve(game: &Game) -> Mode {
    let config = game
        .env
        .get("STEAM_COMPAT_CONFIG")
        .map_or("", String::as_str);
    if has_flag(config, "noxalia") {
        Mode::Excluded
    } else {
        match read(game) {
            Some(Mode::Supported) if has_flag(config, "xalia") => Mode::Full,
            mode => mode.unwrap_or(Mode::Supported),
        }
    }
}

pub(super) fn apply(game: &mut Game) -> Mode {
    let mode = resolve(game);
    game.env.insert("PROTON_USE_XALIA".into(), "0".into());
    let line = if mode == Mode::Excluded {
        "MyNav disabled by Proton policy"
    } else if game.env.contains_key("XALIA_SUPPORTED_ONLY") {
        "MyNav using the game's launcher preference"
    } else if mode == Mode::Full {
        game.env.insert("XALIA_SUPPORTED_ONLY".into(), "0".into());
        "MyNav enabled for all launchers by Proton policy"
    } else {
        game.env.insert("XALIA_SUPPORTED_ONLY".into(), "1".into());
        "MyNav enabled for supported launchers only"
    };
    mygs_library::log::line("launch", line);
    mode
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mynav_skips_bad_entries_and_checks_the_whole_indented_body() {
        let script = r#"
        if appid in [unknown, "42", "bad", 7, '45']:
            ret.add("xalia")
        if appid in [
            "42", # first game
            variable,
            '43',
        ]:
            ret.add('nofsync')
            # Another statement in the same block.
            ret.add("noxalia")
        if appid in ["44"]:
            ret.add("other")
        ret.add("noxalia")
        "#;
        assert_eq!(script_flag(script, "42"), Some(Mode::Excluded));
        assert_eq!(script_flag(script, "43"), Some(Mode::Excluded));
        assert_eq!(script_flag(script, "45"), Some(Mode::Full));
        for id in ["44", "7", "bad"] {
            assert_eq!(script_flag(script, id), Some(Mode::Supported));
        }
    }

    #[test]
    fn mynav_reads_selected_runtime_at_each_launch() {
        let dir = tempfile::tempdir().unwrap();
        let proton = dir.path().join("proton");
        let mut game: Game = serde_json::from_value(serde_json::json!({
            "id":"fixture","name":"Fixture","executable":"/bin/streamscope",
            "args":["--","/bin/myhost","launch-hold","--",proton,"waitforexitandrun","game.exe"],
            "env":{"SteamAppId":"42","STEAM_COMPAT_CONFIG":"foo,xalia"}
        }))
        .unwrap();
        let mut supported = game.clone();
        assert_eq!(apply(&mut supported), Mode::Supported);
        assert_eq!(supported.env["XALIA_SUPPORTED_ONLY"], "1");
        let fixture = r#"
        if appid in ["42"]:
            ret.add("other")
        if appid in [
           "142", # "42"
           '23',
        ]:
            ret.add("noxalia")
        "#;
        std::fs::write(&proton, fixture).unwrap();
        let mut full = game.clone();
        assert_eq!(apply(&mut full), Mode::Full);
        assert_eq!(full.env["XALIA_SUPPORTED_ONLY"], "0");
        game.env.insert(
            "STEAM_COMPAT_CONFIG".into(),
            r"cmdlineappend:option\,xalia".into(),
        );
        assert_eq!(resolve(&game), Mode::Supported);
        game.env.remove("STEAM_COMPAT_CONFIG");
        assert_eq!(resolve(&game), Mode::Supported);
        std::fs::write(
            &proton,
            format!("{fixture}\nif appid in [\"42\"]:\n    ret.add('xalia')"),
        )
        .unwrap();
        assert_eq!(resolve(&game), Mode::Full);
        game.executable = "/bin/umu-run".into();
        game.args.clear();
        game.env
            .insert("PROTONPATH".into(), dir.path().display().to_string());
        std::fs::write(&proton, fixture.replace("142", "42")).unwrap();
        game.env
            .insert("PROTON_COMPAT_CONFIG".into(), "xalia".into());
        assert_eq!(resolve(&game), Mode::Excluded);
        std::fs::write(&proton, "unknown syntax").unwrap();
        assert_eq!(resolve(&game), Mode::Supported);
        game.env
            .insert("STEAM_COMPAT_CONFIG".into(), "noxalia".into());
        assert_eq!(resolve(&game), Mode::Excluded);
    }
    #[test]
    fn mynav_umu_without_protonpath_uses_the_bound_proton_script() {
        let dir = tempfile::tempdir().unwrap();
        let proton = dir.path().join("proton");
        std::fs::write(&proton, "if appid in ['42']:\n    ret.add('noxalia')").unwrap();
        let binding = serde_json::json!({"id":"fixture","kind":"proton","family":"proton","path":proton,"version":"1"});
        let mut game: Game = serde_json::from_value(serde_json::json!({
            "id":"fixture", "name":"Fixture", "executable":"/bin/umu-run",
            "args":["game.exe"], "env":{"GAMEID":"umu-42","MYGS_RUNNER_BINDING":binding.to_string()}
        }))
        .unwrap();
        assert_eq!(resolve(&game), Mode::Excluded);
        for relative in ["GE-Proton", "tools/proton", "../tool"] {
            game.env.insert("PROTONPATH".into(), relative.into());
            assert_eq!(script_path(&game), None);
            assert_eq!(resolve(&game), Mode::Supported);
        }
    }

    #[test]
    fn mynav_ignores_non_proton_compat_config() {
        let dir = tempfile::tempdir().unwrap();
        let proton = dir.path().join("proton");
        std::fs::write(&proton, "if appid in ['43']:\n    ret.add('noxalia')").unwrap();
        let mut game: Game = serde_json::from_value(serde_json::json!({
            "id":"fixture","name":"Fixture","executable":proton,"args":["run"],
            "env":{"SteamAppId":"42","PROTON_COMPAT_CONFIG":"xalia"}
        }))
        .unwrap();
        assert_eq!(resolve(&game), Mode::Supported);
        game.env
            .insert("PROTON_COMPAT_CONFIG".into(), "noxalia".into());
        assert_eq!(resolve(&game), Mode::Supported);
    }
}
