//! Inputs of extension games (protocol 3): what the owner supplies, such as a game dump, and
//! the install state that inputs and builds give a game (`needs_input`, `not_built`, `built`,
//! `stale`). The paths live in the game's settings (`GameSettings.inputs`); the extension checks
//! each one before MyGS keeps it.
use super::page::{adapter_refusal, item_unknown};
use super::page_jobs::disabled;
use super::{InProcessLibrary, PageOf, Refusal};
use mygs_extension::protocol3::{GameEntryV3, InputSpec, InputState};
use mygs_library::LibraryGame;
use mygs_runners::GameSettings;
use mygs_store_contract::codes;
use serde_json::json;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InstallState {
    /// The missing required input, shown as "Needs <label>".
    NeedsInput(InputSpec),
    NotBuilt,
    Built,
    Stale,
}

impl InstallState {
    pub(crate) fn word(&self) -> &'static str {
        match self {
            Self::NeedsInput(_) => "needs_input",
            Self::NotBuilt => "not_built",
            Self::Built => "built",
            Self::Stale => "stale",
        }
    }

    /// A game that needs an input or a build is not installed and cannot launch; a stale build
    /// still launches until it is rebuilt.
    pub(crate) fn apply(&self, game: &mut LibraryGame) {
        let reason = match self {
            Self::NeedsInput(_) => "needs-input",
            Self::NotBuilt => "not-built",
            Self::Built | Self::Stale => "",
        };
        game.installed = reason.is_empty();
        game.launch_ready = reason.is_empty();
        game.readiness_reason = reason.into();
    }

    /// The library entry's `needs` label and `needs_input` object.
    pub(crate) fn needs_fields(&self) -> Option<(&str, serde_json::Value)> {
        let Self::NeedsInput(input) = self else {
            return None;
        };
        Some((&input.label, input_fields(input)))
    }
}

fn input_fields(input: &InputSpec) -> serde_json::Value {
    let mut value = json!({
        "id": input.id,
        "label": input.label,
        "kind": input.kind,
        "optional": input.optional,
        "extensions": input.extensions,
    });
    if let Some(role) = &input.role {
        value["role"] = json!(role);
    }
    if let Some(help) = &input.help {
        value["help"] = json!(help);
    }
    value
}

/// Every declared input for the owner's library entry (`inputs`), never with its path. `state`
/// is `ok` when a picked path is still there, else `missing`.
pub(crate) fn owner_inputs(
    entry: &GameEntryV3,
    settings: &GameSettings,
) -> Option<serde_json::Value> {
    let inputs: Vec<_> = entry
        .inputs
        .iter()
        .map(|input| {
            let mut value = input_fields(input);
            value["state"] = json!(if picked(input, settings) {
                "ok"
            } else {
                "missing"
            });
            value
        })
        .collect();
    (!inputs.is_empty()).then(|| json!(inputs))
}

fn picked(input: &InputSpec, settings: &GameSettings) -> bool {
    settings
        .inputs
        .get(&input.id)
        .is_some_and(|path| input_path(path, &input.kind).is_ok())
}

/// `None` keeps protocol 2's meaning (the entry's own `installed`): no input is missing and the
/// game declares no build.
pub(crate) fn install_state(entry: &GameEntryV3, settings: &GameSettings) -> Option<InstallState> {
    if let Some(missing) = first_missing(entry, settings) {
        return Some(InstallState::NeedsInput(missing.clone()));
    }
    let build = entry.build.as_ref().filter(|b| b.state != "not_needed")?;
    let built = settings
        .builds
        .as_ref()
        .and_then(super::game_builds::active_dir)
        .is_some();
    Some(match (built, build.state.as_str()) {
        (false, _) => InstallState::NotBuilt,
        (true, "stale") => InstallState::Stale,
        (true, _) => InstallState::Built,
    })
}

pub(super) fn first_missing<'a>(
    entry: &'a GameEntryV3,
    settings: &GameSettings,
) -> Option<&'a InputSpec> {
    entry
        .inputs
        .iter()
        .filter(|input| !input.optional)
        .find(|input| !picked(input, settings))
}

/// The path an input may hold: absolute, existing, of the input's kind, and with no link in it
/// (a link could point anywhere later). Returns why not, in words for the owner.
pub(crate) fn input_path(path: &Path, kind: &str) -> Result<PathBuf, &'static str> {
    if !path.is_absolute()
        || !path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return Err("Choose a full path.");
    }
    let meta = path
        .symlink_metadata()
        .map_err(|_| "That path does not exist.")?;
    if meta.file_type().is_symlink() || path.canonicalize().ok().as_deref() != Some(path) {
        return Err("Choose the item itself, not a link to it.");
    }
    match kind {
        "file" if meta.is_file() => Ok(path.to_owned()),
        "folder" if meta.is_dir() => Ok(path.to_owned()),
        "any" if meta.is_file() || meta.is_dir() => Ok(path.to_owned()),
        "file" => Err("Choose a file."),
        "any" => Err("Choose a file or a folder."),
        _ => Err("Choose a folder."),
    }
}

/// The picked path after the input's own rules: a valid path of its kind and, for a file, an
/// extension the input lists when it lists any.
pub(crate) fn checked_input_path(path: &Path, spec: &InputSpec) -> Result<PathBuf, Refusal> {
    let path = input_path(path, &spec.kind).map_err(invalid)?;
    let is_file = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
    if is_file && !spec.extensions.is_empty() {
        let listed = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                spec.extensions
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(extension))
            });
        if !listed {
            return Err(Refusal::new(
                422,
                codes::INPUT_WRONG_TYPE,
                "That file type is not listed for this input.",
            ));
        }
    }
    Ok(path)
}

fn invalid(message: &str) -> Refusal {
    Refusal::new(422, codes::VALUE_INVALID, message)
}

impl InProcessLibrary {
    /// `game.input.set`: the extension checks the path (`inputs.check`); MyGS keeps it only when
    /// the state is `ok` or `unsupported`, so the page can say why a dump does not fit.
    pub(crate) async fn set_game_input(
        &self,
        game_id: &str,
        input: &str,
        path: PathBuf,
    ) -> Result<InputState, Refusal> {
        let target = self.target(PageOf::Game(game_id)).await?;
        if target.disabled {
            return Err(disabled());
        }
        let entry = target.v3.as_ref().ok_or_else(item_unknown)?;
        let spec = entry
            .inputs
            .iter()
            .find(|i| i.id == input)
            .ok_or_else(item_unknown)?;
        let spec = spec.clone();
        let path = tokio::task::spawn_blocking(move || checked_input_path(&path, &spec))
            .await
            .map_err(|_| invalid("That path cannot be read."))??;
        let _hold = target.supervisor.hold();
        let game = target.game.clone().unwrap_or_default();
        let checked = target
            .supervisor
            .call(
                "inputs.check",
                json!({"game": game, "id": input, "path": path}),
            )
            .await
            .map_err(|e| adapter_refusal(&target.ext, "inputs.check", e))?;
        let state = serde_json::from_value::<InputState>(checked)
            .map_err(anyhow::Error::from)
            .and_then(|s| {
                s.validate()?;
                anyhow::ensure!(s.id == input, "inputs.check answered another input");
                Ok(s)
            })
            .map_err(|e| adapter_refusal(&target.ext, "inputs.check", e))?;
        if matches!(state.state.as_str(), "ok" | "unsupported") {
            let (config, game_id, input) =
                (target.config.clone(), game_id.to_owned(), input.to_owned());
            tokio::task::spawn_blocking(move || {
                mygs_runners::update_game_settings(&config, &game_id, |settings| {
                    settings.inputs.insert(input, path);
                    Ok(())
                })
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| r)
            .map_err(|e| {
                mygs_library::log::line("host", &format!("myhost: game input not saved: {e:#}"));
                Refusal::new(500, codes::STORAGE, "The choice could not be saved.")
            })?;
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_extension::protocol3::BuildState;
    use mygs_runners::BuildRecord;

    fn entry(inputs: &[(&str, &str)], build: Option<&str>) -> GameEntryV3 {
        serde_json::from_value(json!({
            "id": "game", "title": "Game", "platform": "ps5", "installed": false,
            "inputs": inputs.iter().map(|(id, label)| json!({"id": id, "label": label, "kind": "folder"})).collect::<Vec<_>>(),
            "build": build.map(|state| BuildState { state: state.into(), version: None }),
        }))
        .unwrap()
    }

    fn entry_json(inputs: serde_json::Value, build: Option<&str>) -> GameEntryV3 {
        serde_json::from_value(json!({
            "id": "game", "title": "Game", "platform": "ps5", "installed": false,
            "inputs": inputs,
            "build": build.map(|state| BuildState { state: state.into(), version: None }),
        }))
        .unwrap()
    }

    #[test]
    fn optional_inputs_never_block() {
        let dir = tempfile::tempdir().unwrap();
        let settings = GameSettings::default();
        let only_optional = entry_json(
            json!([{"id": "dlc", "label": "the add-on", "kind": "file", "optional": true}]),
            None,
        );
        assert_eq!(install_state(&only_optional, &settings), None);

        let both = entry_json(
            json!([
                {"id": "dlc", "label": "the add-on", "kind": "file", "optional": true},
                {"id": "dump", "label": "your game dump", "kind": "folder"}
            ]),
            None,
        );
        assert_eq!(
            install_state(&both, &settings)
                .and_then(|state| { state.needs_fields().map(|(label, _)| label.to_owned()) }),
            Some("your game dump".into())
        );
        let mut settings = settings;
        settings.inputs.insert("dump".into(), dir.path().into());
        assert_eq!(install_state(&both, &settings), None);

        let unbuilt = entry_json(
            json!([
                {"id": "dlc", "label": "the add-on", "kind": "file", "optional": true},
                {"id": "dump", "label": "your game dump", "kind": "folder"}
            ]),
            Some("missing"),
        );
        assert_eq!(
            install_state(&unbuilt, &settings),
            Some(InstallState::NotBuilt)
        );
    }

    #[test]
    fn a_file_with_an_unlisted_extension_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["copy.nup", "copy.zip", "copy.NUP", "noext"] {
            std::fs::write(root.join(name), b"x").unwrap();
        }
        let spec: InputSpec = serde_json::from_value(json!({
            "id": "game", "label": "Your game", "kind": "file", "extensions": ["nup", "xci"]
        }))
        .unwrap();
        assert_eq!(
            checked_input_path(&root.join("copy.nup"), &spec).unwrap(),
            root.join("copy.nup")
        );
        assert_eq!(
            checked_input_path(&root.join("copy.NUP"), &spec).unwrap(),
            root.join("copy.NUP")
        );
        for name in ["copy.zip", "noext"] {
            let refused = checked_input_path(&root.join(name), &spec).unwrap_err();
            assert_eq!(refused.code, "input-wrong-type", "{name}");
        }
        let any: InputSpec = serde_json::from_value(json!({
            "id": "game", "label": "Your game", "kind": "file"
        }))
        .unwrap();
        assert!(checked_input_path(&root.join("copy.zip"), &any).is_ok());
    }

    #[test]
    fn owner_inputs_list_every_input_without_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let dump = dir.path().canonicalize().unwrap().join("secret-place");
        std::fs::create_dir(&dump).unwrap();
        let game = entry_json(
            json!([
                {"id": "dump", "label": "your game dump", "kind": "folder"},
                {"id": "dlc", "label": "the add-on", "kind": "file", "optional": true, "extensions": ["nup"]}
            ]),
            Some("built"),
        );
        let mut settings = GameSettings::default();
        settings.inputs.insert("dump".into(), dump.clone());
        let inputs = owner_inputs(&game, &settings).unwrap();
        assert_eq!(
            inputs,
            json!([
                {"id": "dump", "label": "your game dump", "kind": "folder", "optional": false,
                 "extensions": [], "state": "ok"},
                {"id": "dlc", "label": "the add-on", "kind": "file", "optional": true,
                 "extensions": ["nup"], "state": "missing"}
            ])
        );
        std::fs::remove_dir(&dump).unwrap();
        assert_eq!(
            owner_inputs(&game, &settings).unwrap()[0]["state"],
            "missing"
        );
        assert_eq!(owner_inputs(&entry(&[], None), &settings), None);
    }

    #[test]
    fn role_and_help_reach_the_library_entry() {
        let game = entry_json(
            json!([{
                "id": "dump", "label": "your game dump", "kind": "file", "role": "game",
                "help": "Pick the copy you own", "extensions": ["nup", "xci"]
            }]),
            None,
        );
        let state = install_state(&game, &GameSettings::default()).unwrap();
        let (label, input) = state.needs_fields().expect("a missing required input");
        assert_eq!(label, "your game dump");
        assert_eq!(input["id"], "dump");
        assert_eq!(input["kind"], "file");
        assert_eq!(input["role"], "game");
        assert_eq!(input["help"], "Pick the copy you own");
        assert_eq!(input["extensions"], json!(["nup", "xci"]));
    }

    #[test]
    fn a_game_with_a_missing_input_is_listed_as_needs_input() {
        let dir = tempfile::tempdir().unwrap();
        let game = entry(&[("dump", "your game dump")], Some("stale"));
        let mut settings = GameSettings::default();
        assert_eq!(
            install_state(&game, &settings)
                .as_ref()
                .and_then(|state| state.needs_fields().map(|(label, _)| label)),
            Some("your game dump")
        );
        settings.inputs.insert("dump".into(), dir.path().into());
        assert_eq!(
            install_state(&game, &settings),
            Some(InstallState::NotBuilt)
        );
        std::fs::create_dir(dir.path().join("b1")).unwrap();
        settings.builds = Some(BuildRecord {
            folder: Some(dir.path().into()),
            current: Some("b1".into()),
            ..BuildRecord::default()
        });
        assert_eq!(install_state(&game, &settings), Some(InstallState::Stale));
        let built = entry(&[("dump", "your game dump")], Some("built"));
        assert_eq!(install_state(&built, &settings), Some(InstallState::Built));
        // Nothing to supply and nothing to build: the entry's own `installed` holds.
        assert_eq!(install_state(&entry(&[], None), &settings), None);
        assert_eq!(
            install_state(&entry(&[], Some("not_needed")), &settings),
            None
        );

        let mut library = LibraryGame {
            id: "x/game".into(),
            source: "x".into(),
            source_id: "game".into(),
            name: "Game".into(),
            identity: None,
            ids: Vec::new(),
            installed: true,
            controllers: None,
            launch_ready: true,
            readiness_reason: String::new(),
        };
        let missing = entry(&[("dump", "your game dump")], None);
        install_state(&missing, &GameSettings::default())
            .unwrap()
            .apply(&mut library);
        assert!(!library.installed && !library.launch_ready);
        assert_eq!(library.readiness_reason, "needs-input");
        InstallState::Stale.apply(&mut library);
        assert!(library.installed && library.launch_ready);
    }

    #[test]
    fn an_input_moved_off_disk_makes_the_game_unready_on_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let dump = dir.path().join("dump");
        std::fs::create_dir(&dump).unwrap();
        let game = entry(&[("dump", "your game dump")], None);
        let mut settings = GameSettings::default();
        settings.inputs.insert("dump".into(), dump.clone());
        assert_eq!(install_state(&game, &settings), None);
        std::fs::rename(dump, dir.path().join("moved")).unwrap();
        assert_eq!(
            install_state(&game, &settings)
                .as_ref()
                .and_then(|state| state.needs_fields().map(|(label, _)| label)),
            Some("your game dump")
        );
    }

    #[test]
    fn file_or_folder_inputs_accept_both() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folder = root.join("dump");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(root.join("copy.nup"), b"x").unwrap();
        std::fs::write(root.join("copy.zip"), b"x").unwrap();
        let spec: InputSpec = serde_json::from_value(json!({
            "id": "game", "label": "Your game", "kind": "any", "extensions": ["nup"]
        }))
        .unwrap();
        spec.validate().unwrap();
        assert_eq!(checked_input_path(&folder, &spec).unwrap(), folder);
        assert_eq!(
            checked_input_path(&root.join("copy.nup"), &spec).unwrap(),
            root.join("copy.nup")
        );
        let refused = checked_input_path(&root.join("copy.zip"), &spec).unwrap_err();
        assert_eq!(refused.code, "input-wrong-type");
        let plain: InputSpec = serde_json::from_value(json!({
            "id": "game", "label": "Your game", "kind": "any"
        }))
        .unwrap();
        assert!(checked_input_path(&root.join("copy.zip"), &plain).is_ok());

        let file: InputSpec = serde_json::from_value(json!({
            "id": "game", "label": "Your game", "kind": "file"
        }))
        .unwrap();
        assert_eq!(input_path(&folder, "file"), Err("Choose a file."));
        assert_eq!(
            checked_input_path(&folder, &file).unwrap_err().message,
            "Choose a file."
        );
        assert!(input_path(&folder, "folder").is_ok());
    }

    #[test]
    fn input_paths_are_absolute_existing_of_their_kind_and_never_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folder = root.join("dump");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(root.join("file"), b"x").unwrap();
        assert_eq!(input_path(&folder, "folder"), Ok(folder.clone()));
        assert!(input_path(Path::new("dump"), "folder").is_err());
        assert!(input_path(&root.join("dump/../dump"), "folder").is_err());
        assert!(input_path(&root.join("missing"), "folder").is_err());
        assert!(input_path(&root.join("file"), "folder").is_err());
        assert!(input_path(&folder, "file").is_err());
        let outside = tempfile::tempdir().unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(input_path(&link, "folder").is_err());
    }
}
