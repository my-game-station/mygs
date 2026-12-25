use anyhow::Error;
use mygs_extension::adapter::AdapterError;
use mygs_extension::protocol3::GameEntryV3;
use mygs_extension::supervisor::Builtin;
use mygs_page::validate::{PageKind, sanitize, value_items};
use mygs_recomp::format;
use mygs_recomp::places::Places;
use mygs_recomp::reader::{Reader, mark_stale};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const ID: &str = "example-recomp";
const VERSION: &str = "1.2.3";

fn device(os: &str, gpu: &str) -> Value {
    json!({
        "os": os,
        "gpu_vendor": gpu,
        "gpu_name": "Test GPU",
        "vram_mib": 8192,
        "cpu_vendor": "GenuineIntel",
        "cpu_level": "x86_64_v3",
        "screen": [1920, 1080]
    })
}

struct Fixture {
    _dir: TempDir,
    reader: Reader,
    root: PathBuf,
    install: PathBuf,
    data: PathBuf,
    state_dir: PathBuf,
    config: PathBuf,
    game_input: PathBuf,
}

fn fixture_with(value: &Value) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let install = root.join("game");
    let data = root.join("game.data");
    let state_dir = root.join("extension");
    fs::create_dir_all(&install).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    let game_input = root.join("dump.nup");
    fs::write(&game_input, b"not read by the plan").unwrap();
    let recomp = format::parse(&serde_json::to_vec(value).unwrap()).unwrap();
    let places = Places::new(&install, &data).unwrap();
    let reader = Reader::new(ID, VERSION, recomp, places, state_dir.clone());
    reader.hello(&json!({"device": device("linux", "nvidia")}));
    let config = data.join("home/.config/example/settings.ini");
    Fixture {
        _dir: dir,
        reader,
        root,
        install,
        data,
        state_dir,
        config,
        game_input,
    }
}

fn fixture() -> Fixture {
    let value: Value = serde_json::from_slice(include_bytes!("fixtures/full.json")).unwrap();
    fixture_with(&value)
}

fn full_value() -> Value {
    serde_json::from_slice(include_bytes!("fixtures/full.json")).unwrap()
}

fn roots(f: &Fixture) -> mygs_extension::protocol::Roots {
    mygs_extension::protocol::Roots {
        install: f.install.clone(),
        data: f.data.clone(),
        user: Vec::new(),
        generated: BTreeMap::new(),
        builds: Vec::new(),
        games: Vec::new(),
    }
}

async fn validate_answers(f: &Fixture) -> usize {
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let description: mygs_page::Description = serde_json::from_value(page.clone()).unwrap();
    let (clean, warnings) = sanitize(description, PageKind::Game).unwrap();
    assert!(
        warnings.is_empty(),
        "page warnings: {warnings:?} for {page}"
    );
    let values = value_items(&clean).count();

    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let games = reply["games"].as_array().unwrap();
    assert_eq!(games.len(), 1);
    let entry: GameEntryV3 = serde_json::from_value(games[0].clone()).unwrap();
    entry.validate(&roots(f)).unwrap();
    values
}

fn plan_params(f: &Fixture, extra: Value) -> Value {
    let mut params = json!({
        "job": "build",
        "game": ID,
        "params": {
            "action": "build",
            "location": null,
            "version": "1",
            "channel": null,
            "inputs": {"game": f.game_input},
            "profile": null,
            "payload": null,
            "device": device("linux", "nvidia")
        },
        "cleanup": false,
        "resume": null
    });
    if let Value::Object(extra) = extra
        && let Some(p) = extra.get("device")
    {
        params["params"]["device"] = p.clone();
    }
    params
}

fn launch_params(_f: &Fixture, play: &str, controllers: &[&str], input: &Path) -> Value {
    json!({
        "game": ID,
        "standard": {},
        "values": {},
        "capture": "gamescope",
        "play": play,
        "controllers": controllers,
        "device": device("linux", "nvidia"),
        "inputs": {"game": input}
    })
}

fn sections(page: &Value) -> &Vec<Value> {
    page["sections"].as_array().unwrap()
}

fn find_item<'a>(page: &'a Value, id: &str) -> &'a Value {
    for section in sections(page) {
        for item in section["items"].as_array().unwrap() {
            if item["id"] == id {
                return item;
            }
        }
    }
    panic!("no item {id} in {page}");
}

fn find_section<'a>(page: &'a Value, title: &str) -> &'a Value {
    sections(page)
        .iter()
        .find(|s| s["title"] == title)
        .unwrap_or_else(|| panic!("no section {title} in {page}"))
}

fn option_value(item: &Value, label: &str) -> String {
    item["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["label"] == label)
        .unwrap_or_else(|| panic!("no option {label} in {item}"))["value"]
        .as_str()
        .unwrap()
        .to_string()
}

fn error_code(error: &Error) -> Option<&str> {
    error
        .downcast_ref::<AdapterError>()
        .map(|e| e.code.as_str())
}

fn write_nso(folder: &Path, build: [u8; 16]) {
    let exefs = folder.join("exefs");
    fs::create_dir_all(&exefs).unwrap();
    let mut header = vec![0u8; 0x100];
    header[0..4].copy_from_slice(b"NSO0");
    header[0x40..0x50].copy_from_slice(&build);
    fs::write(exefs.join("main"), header).unwrap();
}

fn make_example_program(f: &Fixture) {
    fs::write(f.install.join("Example"), b"#!/bin/sh\n").unwrap();
    fs::write(f.install.join("Example.exe"), b"MZ").unwrap();
}

#[tokio::test]
async fn library_entry_has_the_inputs_and_build_state() {
    let f = fixture();
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let games = reply["games"].as_array().unwrap();
    assert_eq!(games.len(), 1);
    let game = &games[0];
    assert_eq!(game["id"], ID);
    assert_eq!(game["title"], "Example Recomp");
    assert_eq!(game["installed"], true);
    let inputs = game["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0]["id"], "game");
    assert_eq!(inputs[0]["label"], "Your game copy (.nup or folder)");
    assert_eq!(inputs[0]["kind"], "any");
    assert_eq!(inputs[0]["role"], "game");
    assert_eq!(inputs[0]["optional"], false);
    assert_eq!(inputs[0]["extensions"], json!(["nup"]));
    assert!(
        inputs[0]["help"]
            .as_str()
            .unwrap()
            .contains("Pick the copy")
    );
    assert_eq!(inputs[1]["id"], "extras");
    assert_eq!(inputs[1]["kind"], "folder");
    assert_eq!(inputs[1]["role"], "other");
    assert_eq!(inputs[1]["optional"], true);
    assert_eq!(game["build"]["state"], "missing");

    let entry: GameEntryV3 = serde_json::from_value(game.clone()).unwrap();
    let roots = mygs_extension::protocol::Roots {
        install: f.install.clone(),
        data: f.data.clone(),
        user: Vec::new(),
        generated: BTreeMap::new(),
        builds: Vec::new(),
        games: Vec::new(),
    };
    entry.validate(&roots).unwrap();

    fs::create_dir_all(f.install.join("build")).unwrap();
    fs::write(f.install.join("build/ready.json"), b"{}").unwrap();
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    assert_eq!(reply["games"][0]["build"]["state"], "built");

    mark_stale(&f.state_dir).unwrap();
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    assert_eq!(reply["games"][0]["build"]["state"], "stale");

    f.reader
        .call(
            "job.finished",
            json!({"job": "build", "game": ID, "outcome": "completed"}),
        )
        .await
        .unwrap();
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    assert_eq!(reply["games"][0]["build"]["state"], "built");
}

#[tokio::test]
async fn settings_become_choices_and_write_their_keys() {
    let f = fixture();
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let resolution = find_item(&page, "resolution");
    assert_eq!(resolution["kind"], "choice");
    assert_eq!(resolution["scope"], "game");
    assert_eq!(resolution["label"], "Resolution");
    assert!(resolution["help"].as_str().unwrap().contains("draws at"));
    let graphics = find_section(&page, "Graphics");
    assert_eq!(graphics["surface"], "panel");
    assert_eq!(graphics["tab"], "source");
    assert!(
        graphics["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "resolution")
    );
    let fullscreen = find_item(&page, "fullscreen");
    let advanced = sections(&page)
        .iter()
        .find(|s| {
            s["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["id"] == "fullscreen")
        })
        .unwrap();
    assert_eq!(advanced["tab"], "advanced");
    assert_eq!(advanced["title"], "Graphics");
    assert_eq!(fullscreen["kind"], "choice");
    let display = find_section(&page, "Display");
    assert_eq!(display["tab"], "source");

    let value = option_value(resolution, "720p");
    let values = f
        .reader
        .call("values.get", json!({"scope": "game", "game": ID}))
        .await
        .unwrap();
    assert_eq!(values["values"]["resolution"], value);

    let target = option_value(resolution, "1440p");
    f.reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"resolution": target}}),
        )
        .await
        .unwrap();
    let text = fs::read_to_string(&f.config).unwrap();
    assert!(text.contains("resolution_scale=2"), "{text}");
    assert!(text.contains("width=2560"), "{text}");
    let values = f
        .reader
        .call("values.get", json!({"scope": "game", "game": ID}))
        .await
        .unwrap();
    assert_eq!(values["values"]["resolution"], target);

    let accuracy = option_value(find_item(&page, "shader_mode"), "Accurate");
    f.reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"shader_mode": accuracy}}),
        )
        .await
        .unwrap();
    let text = fs::read_to_string(&f.config).unwrap();
    assert!(text.contains("shader_quality=accurate"), "{text}");
    assert!(text.contains("shader_cache=on"), "{text}");
    assert_eq!(
        fs::metadata(&f.config).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[tokio::test]
async fn an_unknown_file_value_is_its_own_choice() {
    let f = fixture();
    fs::create_dir_all(f.config.parent().unwrap()).unwrap();
    fs::write(&f.config, "[Graphics]\nresolution_scale=9\nwidth=999\n").unwrap();
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let resolution = find_item(&page, "resolution");
    let raw = option_value(resolution, "9");
    assert_eq!(resolution["default"], raw);
    let values = f
        .reader
        .call("values.get", json!({"scope": "game", "game": ID}))
        .await
        .unwrap();
    assert_eq!(values["values"]["resolution"], raw);

    let target = option_value(resolution, "720p");
    f.reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"resolution": target}}),
        )
        .await
        .unwrap();
    let text = fs::read_to_string(&f.config).unwrap();
    assert!(text.contains("resolution_scale=1"), "{text}");
    assert!(text.contains("width=1280"), "{text}");
}

#[tokio::test]
async fn options_are_filtered_by_os_and_gpu() {
    let f = fixture();
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let setup = find_section(&page, "Setup");
    let ids: Vec<&str> = setup["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["all_shaders", "dlss", "build_tools"], "{setup}");
    let all = find_item(&page, "all_shaders");
    assert_eq!(all["kind"], "switch");
    assert_eq!(all["default"], true);
    let dlss = find_item(&page, "dlss");
    assert_eq!(dlss["default"], false);
    let help = dlss["help"].as_str().unwrap();
    assert!(help.contains("Example graphics SDK licence"), "{help}");
    assert!(help.contains("https://example.org/sdk-licence"), "{help}");
    let tools = find_item(&page, "build_tools");
    assert_eq!(tools["default"], true);
    assert!(tools["disabled_reason"].is_string(), "{tools}");

    f.reader.hello(&json!({"device": device("windows", "amd")}));
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let setup = find_section(&page, "Setup");
    let ids: Vec<&str> = setup["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["all_shaders", "xess", "amd_extras"], "{setup}");
    assert!(
        find_item(&page, "xess")["help"]
            .as_str()
            .unwrap()
            .contains("https://example.org/xess-licence")
    );
}

#[tokio::test]
async fn licence_options_start_off_and_pass_only_when_on() {
    let f = fixture();
    make_example_program(&f);
    let params = plan_params(&f, json!({}));
    let plan = f.reader.call("job.plan", params.clone()).await.unwrap();
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(!argv.contains(&"--fetch-ngx-sdk"), "{argv:?}");
    assert!(!argv.contains(&"--accept-ngx-licence"), "{argv:?}");

    let values = f
        .reader
        .call("values.get", json!({"scope": "game", "game": ID}))
        .await
        .unwrap();
    assert_eq!(values["values"]["dlss"], false);
    assert_eq!(values["values"]["build_tools"], true);

    f.reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"dlss": true}}),
        )
        .await
        .unwrap();
    let plan = f.reader.call("job.plan", params.clone()).await.unwrap();
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(argv.contains(&"--fetch-ngx-sdk"), "{argv:?}");
    assert!(argv.contains(&"--accept-ngx-licence"), "{argv:?}");
    let state_file = f.state_dir.join("reader-state.json");
    assert_eq!(
        fs::metadata(&state_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    f.reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"dlss": false}}),
        )
        .await
        .unwrap();
    let plan = f.reader.call("job.plan", params.clone()).await.unwrap();
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(!argv.contains(&"--fetch-ngx-sdk"), "{argv:?}");

    let refused = f
        .reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"build_tools": false}}),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("invalid-params"));
}

#[tokio::test]
async fn the_build_plan_has_the_args_env_and_done_files() {
    let f = fixture();
    make_example_program(&f);
    let reply = f
        .reader
        .call("job.plan", plan_params(&f, json!({})))
        .await
        .unwrap();
    let plan: mygs_extension::protocol::JobPlan = serde_json::from_value(reply.clone()).unwrap();
    assert_eq!(plan.progress, "lines");
    assert_eq!(plan.argv[0], f.install.join("Example").to_string_lossy());
    let argv: Vec<&str> = plan.argv.iter().map(String::as_str).collect();
    assert!(argv.contains(&"--prepare"));
    assert!(argv.contains(&"--game"));
    assert!(argv.contains(&f.game_input.to_str().unwrap()));
    assert!(argv.contains(&"--all-shaders"));
    assert!(argv.contains(&"--accept-build-tools"));
    assert!(!argv.iter().any(|a| a.ends_with(".exe")));
    assert_eq!(plan.env["RECOMPLAUNCHER"], "1");
    assert_eq!(
        plan.env["RECOMPLAUNCHER_VERSION"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(plan.env["RECOMPLAUNCHER_DATA"], f.data.to_string_lossy());
    assert_eq!(plan.env["HOME"], f.data.join("home").to_string_lossy());
    assert_eq!(
        plan.env["XDG_CONFIG_HOME"],
        f.data.join("home/.config").to_string_lossy()
    );
    assert_eq!(
        plan.env["XDG_DATA_HOME"],
        f.data.join("home/.local/share").to_string_lossy()
    );
    assert_eq!(
        plan.env["XDG_CACHE_HOME"],
        f.data.join("cache").to_string_lossy()
    );
    assert_eq!(
        plan.env["EXAMPLE_PREP"],
        f.data.join("cache").to_string_lossy()
    );
    assert_eq!(plan.cwd, f.install);
    assert_eq!(plan.writable, vec![f.install.clone(), f.data.clone()]);
    assert_eq!(
        plan.done,
        vec![
            f.install
                .join("build/ready.json")
                .to_string_lossy()
                .to_string()
        ]
    );
}

#[tokio::test]
async fn the_launch_plan_applies_config_first() {
    let f = fixture();
    make_example_program(&f);
    let plan = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap();
    let text = fs::read_to_string(&f.config).unwrap();
    assert!(text.contains("resolution_scale=1"), "{text}");
    assert!(text.contains("width=1280"), "{text}");
    assert!(text.contains("volume=80"), "{text}");
    assert!(text.contains("renderer=1"), "{text}");
    assert!(text.contains("version=1"), "{text}");
    assert!(
        text.contains(&format!("game_path={}", f.game_input.display())),
        "{text}"
    );
    assert!(!f.data.join("extra.toml").exists());
    let names: Vec<String> = fs::read_dir(f.config.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        names,
        vec!["settings.ini".to_string()],
        "left a temp file behind"
    );

    fs::write(
        &f.config,
        "; my comment\n[Graphics]\nresolution_scale=2\nwidth=2560\nvolume=45\nversion=9\n",
    )
    .unwrap();
    let other = f.root.join("other.nup");
    fs::write(&other, b"x").unwrap();
    f.reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &other),
        )
        .await
        .unwrap();
    let text = fs::read_to_string(&f.config).unwrap();
    assert!(text.starts_with("; my comment\n"), "{text}");
    assert!(text.contains("resolution_scale=2"), "{text}");
    assert!(text.contains("width=2560"), "{text}");
    assert!(text.contains("volume=45"), "{text}");
    assert!(text.contains("version=1"), "always is written: {text}");
    assert!(text.contains("renderer=1"), "ensure fills missing: {text}");
    assert!(
        text.contains(&format!("game_path={}", other.display())),
        "{text}"
    );

    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(argv[0], f.install.join("Example").to_string_lossy());
    assert!(argv.contains(&"--profile"));
    assert!(argv.contains(&f.install.join("profile").to_string_lossy().as_ref()));
    assert!(argv.contains(&f.game_input.to_string_lossy().as_ref()));
    assert_eq!(plan["cwd"], f.install.to_string_lossy().as_ref());
    assert_eq!(plan["env"]["EXAMPLE_GAME"], "1");
    assert_eq!(plan["env"]["RECOMPLAUNCHER"], "1");
    assert_eq!(plan["env"]["RECOMPLAUNCHER_MODE"], "desktop");
    assert_eq!(plan["env"]["RECOMPLAUNCHER_PAD"], "xbox");
}

#[tokio::test]
async fn recomp_paths_stay_in_its_data() {
    let f = fixture();
    make_example_program(&f);
    let plan = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "stream", &["dualsense"], &f.game_input),
        )
        .await
        .unwrap();
    assert!(f.config.starts_with(&f.data));
    assert!(f.config.exists());
    let home = f.data.join("home");
    assert_eq!(plan["env"]["HOME"], home.to_string_lossy().as_ref());
    assert_eq!(
        plan["env"]["XDG_CONFIG_HOME"],
        home.join(".config").to_string_lossy().as_ref()
    );
    assert_eq!(
        plan["env"]["XDG_DATA_HOME"],
        home.join(".local/share").to_string_lossy().as_ref()
    );
    assert_eq!(
        plan["env"]["XDG_CACHE_HOME"],
        f.data.join("cache").to_string_lossy().as_ref()
    );
    assert_eq!(
        plan["env"]["RECOMPLAUNCHER_DATA"],
        f.data.to_string_lossy().as_ref()
    );
    assert_eq!(plan["env"]["RECOMPLAUNCHER_MODE"], "bigpicture");
    assert_eq!(plan["env"]["RECOMPLAUNCHER_PAD"], "playstation");
    for save in plan["saves"].as_array().unwrap() {
        let path = PathBuf::from(save.as_str().unwrap());
        assert!(
            path.starts_with(&f.install) || path.starts_with(&f.data),
            "save {} is outside install and data",
            path.display()
        );
    }
    let list: Vec<PathBuf> = plan["saves"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| PathBuf::from(s.as_str().unwrap()))
        .collect();
    assert!(list.contains(&f.data.join("home/.config/example/saves")));
    assert!(list.contains(&f.data.join("home/.local/share/example/saves")));
    assert!(list.contains(&f.install.join("saves")));
    assert!(list.contains(&f.install.join("settings.ini")));
}

#[tokio::test]
async fn exit_codes_and_saves_reach_the_launch_plan() {
    let f = fixture();
    make_example_program(&f);
    let plan = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap();
    let codes = plan["exit_codes"].as_object().unwrap();
    assert_eq!(codes.get("120").unwrap(), "The game copy is missing.");
    assert_eq!(codes.get("121").unwrap(), "The game files are not built.");
    assert_eq!(
        codes.get("123").unwrap(),
        "The game could not write its data."
    );
    assert_eq!(codes.get("0").unwrap(), "ok");
    let saves: Vec<&str> = plan["saves"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert_eq!(saves.len(), 6);
    assert!(saves.contains(&f.install.join("saves").to_string_lossy().as_ref()));
    assert!(saves.contains(&f.data.join("saves").to_string_lossy().as_ref()));
    assert!(
        saves.contains(
            &f.data
                .join("home/.config/example/saves")
                .to_string_lossy()
                .as_ref()
        )
    );
    assert!(
        saves.contains(
            &f.data
                .join("home/.local/share/example/saves")
                .to_string_lossy()
                .as_ref()
        )
    );
    assert!(saves.contains(&f.data.join("profiles/*.sav").to_string_lossy().as_ref()));
    assert!(saves.contains(&f.install.join("settings.ini").to_string_lossy().as_ref()));
    let parsed: mygs_extension::protocol::LaunchPlan = serde_json::from_value(plan).unwrap();
    assert_eq!(parsed.exit_codes.len(), 4);
    assert_eq!(parsed.saves.len(), 6);
}

#[tokio::test]
async fn inputs_check_checks_nup_build_and_folder_file() {
    let f = fixture();
    let good = f.root.join("good");
    write_nso(
        &good,
        [
            0xa1, 0xb2, 0xc3, 0xd4, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
        ],
    );
    let reply = f
        .reader
        .call(
            "inputs.check",
            json!({"game": ID, "id": "game", "path": good}),
        )
        .await
        .unwrap();
    assert_eq!(reply["id"], "game");
    assert_eq!(reply["state"], "ok");

    let wrong = f.root.join("wrong");
    write_nso(
        &wrong,
        [0x11, 0x22, 0x33, 0x44, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    );
    let refused = f
        .reader
        .call(
            "inputs.check",
            json!({"game": ID, "id": "game", "path": wrong}),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("input-wrong-copy"));
    assert!(refused.to_string().contains("a1b2c3d4"), "{refused}");

    let nup = f.root.join("game.nup");
    fs::write(&nup, b"container").unwrap();
    let reply = f
        .reader
        .call(
            "inputs.check",
            json!({"game": ID, "id": "game", "path": nup}),
        )
        .await
        .unwrap();
    assert_eq!(reply["state"], "unsupported");

    let extras = f.root.join("extras");
    fs::create_dir_all(&extras).unwrap();
    let reply = f
        .reader
        .call(
            "inputs.check",
            json!({"game": ID, "id": "extras", "path": extras}),
        )
        .await
        .unwrap();
    assert_eq!(reply["state"], "missing");
    assert!(reply["message"].as_str().unwrap().contains("data.bin"));
    fs::write(extras.join("data.bin"), b"x").unwrap();
    let reply = f
        .reader
        .call(
            "inputs.check",
            json!({"game": ID, "id": "extras", "path": extras}),
        )
        .await
        .unwrap();
    assert_eq!(reply["state"], "ok");
}

#[tokio::test]
async fn no_linux_program_is_refused() {
    let f = fixture();
    fs::write(f.install.join("Example.exe"), b"MZ").unwrap();
    let refused = f
        .reader
        .call("job.plan", plan_params(&f, json!({})))
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-no-linux-build"));
    let refused = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-no-linux-build"));
}

#[tokio::test]
async fn args_settings_come_from_the_state_file_and_launch_plan() {
    let f = fixture();
    make_example_program(&f);
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let item = find_item(&page, "frame_limit");
    let sixty = option_value(item, "60");
    let one_twenty = option_value(item, "120");
    let plan = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap();
    assert!(
        !plan["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "--fps")
    );
    let values = f
        .reader
        .call("values.get", json!({"scope": "game", "game": ID}))
        .await
        .unwrap();
    assert_eq!(values["values"]["frame_limit"], sixty);
    f.reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"frame_limit": one_twenty}}),
        )
        .await
        .unwrap();
    let plan = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap();
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(argv.contains(&"--fps"), "{argv:?}");
    assert!(argv.contains(&"120"), "{argv:?}");
    let values = f
        .reader
        .call("values.get", json!({"scope": "game", "game": ID}))
        .await
        .unwrap();
    assert_eq!(values["values"]["frame_limit"], one_twenty);
}

#[tokio::test]
async fn a_symlinked_config_is_refused() {
    let f = fixture();
    make_example_program(&f);
    let outside = f.root.join("outside.ini");
    fs::write(&outside, b"keep this").unwrap();
    fs::create_dir_all(f.config.parent().unwrap()).unwrap();
    symlink(&outside, &f.config).unwrap();
    let refused = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-link"));
    assert_eq!(fs::read(&outside).unwrap(), b"keep this");
    assert!(
        fs::symlink_metadata(&f.config)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let refused = f
        .reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"resolution": "720p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-link"));
    assert_eq!(fs::read(&outside).unwrap(), b"keep this");
}

#[tokio::test]
async fn config_files_inside_an_input_are_refused_and_the_dump_is_unchanged() {
    let mut value = full_value();
    value["config"][0]["file"] = json!([{ "path": "{input:game}/x.ini" }]);
    let f = fixture_with(&value);
    make_example_program(&f);
    let dump = f.root.join("dump");
    fs::create_dir_all(&dump).unwrap();
    fs::write(dump.join("game.nso"), b"save").unwrap();
    let before: Vec<_> = fs::read_dir(&dump)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();

    let refused = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &dump),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-path-outside"));
    assert!(!dump.join("x.ini").exists());
    let after: Vec<_> = fs::read_dir(&dump)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(before, after);

    let refused = f
        .reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"resolution": "720p"}}),
        )
        .await
        .unwrap_err();
    assert!(error_code(&refused).is_some());
    assert!(!dump.join("x.ini").exists());
}

#[tokio::test]
async fn a_symlinked_config_folder_is_not_followed() {
    let mut value = full_value();
    value["config"][0]["file"] = json!([{ "path": "{install}/profile/settings.ini" }]);
    let f = fixture_with(&value);
    make_example_program(&f);
    let outside = f.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, f.install.join("profile")).unwrap();

    let refused = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-link"));
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    assert!(!outside.join("settings.ini").exists());
}

#[tokio::test]
async fn config_folders_under_data_are_private() {
    let f = fixture();
    make_example_program(&f);
    f.reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap();
    for folder in [
        f.data.join("home"),
        f.data.join("home/.config"),
        f.data.join("home/.config/example"),
    ] {
        assert_eq!(
            fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
            0o700,
            "{}",
            folder.display()
        );
    }
}

#[tokio::test]
async fn ids_the_host_refuses_are_dropped_and_the_rest_validates() {
    let full = fixture();
    assert_eq!(validate_answers(&full).await, 8);

    let mut value = full_value();
    value["inputs"].as_array_mut().unwrap().push(json!({
        "id": "Game",
        "label": "Uppercase id"
    }));
    value["inputs"].as_array_mut().unwrap().push(json!({
        "id": "a".repeat(33),
        "label": "Long id"
    }));
    value["settings"].as_array_mut().unwrap().push(json!({
        "id": "Bad Setting",
        "label": "Bad setting",
        "choices": [{ "label": "A", "set": { "x": "1" } }]
    }));
    let f = fixture_with(&value);
    assert_eq!(validate_answers(&f).await, 8);
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let inputs = reply["games"][0]["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 2);
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    assert!(page["sections"].as_array().unwrap().iter().all(|section| {
        section["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != "Bad Setting")
    }));
}

#[tokio::test]
async fn ini_values_with_line_breaks_are_refused() {
    let mut value = full_value();
    value["config"][0]["always"]["version"] = json!("1\ninjected=1");
    let f = fixture_with(&value);
    make_example_program(&f);
    let refused = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-write"));
    assert!(!f.config.exists());

    let mut value = full_value();
    value["settings"][0]["choices"][1]["set"]["width"] = json!("2560\r\ninjected=1");
    let f = fixture_with(&value);
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let target = option_value(find_item(&page, "resolution"), "1440p");
    let refused = f
        .reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"resolution": target}}),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-write"));
    assert!(!f.config.exists());

    let f = fixture();
    make_example_program(&f);
    let bad_input = f.root.join("bad\nname.nup");
    fs::write(&bad_input, b"x").unwrap();
    let refused = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &bad_input),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-write"));
    assert!(!f.config.exists());
}

#[tokio::test]
async fn ini_keys_with_line_breaks_are_refused() {
    let mut value = full_value();
    value["config"][0]["always"]["version\ninjected"] = json!("1");
    let f = fixture_with(&value);
    make_example_program(&f);
    let refused = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-write"));
    assert!(!f.config.exists());

    let mut value = full_value();
    value["settings"][0]["choices"][1]["set"]["width\r\ninjected"] = json!("1");
    let f = fixture_with(&value);
    let page = f
        .reader
        .call("page.describe", json!({"game": ID}))
        .await
        .unwrap();
    let target = option_value(find_item(&page, "resolution"), "1440p");
    let refused = f
        .reader
        .call(
            "values.set",
            json!({"scope": "game", "game": ID, "values": {"resolution": target}}),
        )
        .await
        .unwrap_err();
    assert_eq!(error_code(&refused), Some("recomp-config-write"));
    assert!(!f.config.exists());
}

#[tokio::test]
async fn input_paths_are_dropped_from_done_files_and_saves() {
    let mut value = full_value();
    value["prepare"]["done"] = json!(["{input:game}/ready.json", "{install}/build/ready.json"]);
    value["saves"] = json!(["{input:game}/save.sav", "{data}/save.sav"]);
    let f = fixture_with(&value);
    make_example_program(&f);
    let plan = f
        .reader
        .call("job.plan", plan_params(&f, json!({})))
        .await
        .unwrap();
    assert_eq!(
        plan["done"],
        json!([f
            .install
            .join("build/ready.json")
            .to_string_lossy()
            .to_string()])
    );
    let plan = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap();
    assert_eq!(
        plan["saves"],
        json!([f.data.join("save.sav").to_string_lossy().to_string()])
    );
}

#[tokio::test]
async fn file_or_folder_inputs_accept_both() {
    let mut value = full_value();
    value["inputs"] = json!([
        {
            "id": "mixed",
            "label": "Mixed copy",
            "role": "game",
            "formats": [
                { "type": "file", "extensions": ["nup"] },
                { "type": "folder" }
            ]
        },
        {
            "id": "single_file",
            "label": "Single file",
            "formats": [{ "type": "file", "extensions": ["bin"] }]
        },
        {
            "id": "single_folder",
            "label": "Single folder",
            "formats": [{ "type": "folder" }]
        }
    ]);
    let f = fixture_with(&value);
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let inputs = reply["games"][0]["inputs"].as_array().unwrap();
    assert_eq!(inputs[0]["kind"], "any");
    assert_eq!(inputs[1]["kind"], "file");
    assert_eq!(inputs[2]["kind"], "folder");
    let entry: GameEntryV3 = serde_json::from_value(reply["games"][0].clone()).unwrap();
    entry.validate(&roots(&f)).unwrap();
}

#[tokio::test]
async fn long_labels_keep_their_text_in_help() {
    let long = "Choose the original game copy you dumped yourself, either the folder with all of its files or the archive file you exported from the console before building the game on your own machine";
    assert!(long.chars().count() > 160);
    let mut value = full_value();
    value["inputs"] = json!([{
        "id": "game",
        "label": long,
        "formats": [{ "type": "file", "extensions": ["nup"] }],
        "check": { "nup_build_id": "a1b2c3d4" }
    }]);
    let f = fixture_with(&value);
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let input = &reply["games"][0]["inputs"][0];
    assert_eq!(
        input["label"],
        "Choose the original game copy you dumped yourself"
    );
    let help = input["help"].as_str().unwrap();
    assert!(help.contains(long), "help lost the full label: {help:?}");
    let entry: GameEntryV3 = serde_json::from_value(reply["games"][0].clone()).unwrap();
    entry.validate(&roots(&f)).unwrap();
}

#[tokio::test]
async fn nup_build_id_implies_nup() {
    let mut value = full_value();
    value["inputs"] = json!([
        {
            "id": "game",
            "label": "Your game",
            "formats": [{ "type": "file" }, { "type": "folder" }],
            "check": { "nup_build_id": "a1b2c3d4" }
        },
        {
            "id": "explicit",
            "label": "Another copy",
            "formats": [{ "type": "file", "extensions": ["bin"] }],
            "check": { "nup_build_id": "a1b2c3d4" }
        }
    ]);
    let f = fixture_with(&value);
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let inputs = reply["games"][0]["inputs"].as_array().unwrap();
    assert_eq!(inputs[0]["kind"], "any");
    assert_eq!(inputs[0]["extensions"], json!(["nup"]));
    assert_eq!(inputs[1]["extensions"], json!(["bin"]));
}

#[tokio::test]
async fn inputs_needed_only_for_some_formats_are_optional() {
    let mut value = full_value();
    value["inputs"] = json!([
        {
            "id": "game",
            "label": "Your game copy",
            "role": "game",
            "formats": [
                { "type": "file", "extensions": ["gamebin"], "requires": ["tokens"] },
                { "type": "file", "extensions": ["plainpack"] }
            ]
        },
        {
            "id": "tokens",
            "label": "Your token file",
            "role": "key",
            "formats": [{ "type": "file", "extensions": ["tok"] }]
        },
        {
            "id": "extras",
            "label": "Extra folder",
            "role": "other",
            "optional": true,
            "formats": [{ "type": "folder" }]
        }
    ]);
    value["prepare"]["args"] = json!([
        "--prepare",
        "--game",
        "{input:game}",
        "--tokens={input:tokens}"
    ]);
    let f = fixture_with(&value);
    make_example_program(&f);
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let inputs = reply["games"][0]["inputs"].as_array().unwrap();
    assert_eq!(inputs[0]["optional"], false);
    assert_eq!(inputs[1]["optional"], true);
    let help = inputs[1]["help"].as_str().unwrap();
    assert!(help.contains("gamebin"), "help names no format: {help:?}");
    assert_eq!(inputs[2]["optional"], true);

    let plan = f
        .reader
        .call("job.plan", plan_params(&f, json!({})))
        .await
        .unwrap();
    let argv = plan["argv"].as_array().unwrap();
    assert!(
        !argv
            .iter()
            .any(|arg| arg.as_str().unwrap().contains("tokens")),
        "a missing optional input's argument is dropped: {argv:?}"
    );
}

#[tokio::test]
async fn the_legacy_game_field_is_an_input() {
    let value = json!({
        "format": 1,
        "name": "Legacy Example",
        "game": {
            "kind": "folder",
            "label": "Your own extracted game copy",
            "check": { "file": "boot.bin" },
            "update": {
                "into": "update",
                "label": "Your title update",
                "accepts": "file or folder",
                "optional": true
            }
        },
        "start": {
            "program": ["LegacyGame"],
            "args": ["--copy={game}"]
        }
    });
    let f = fixture_with(&value);
    fs::write(f.install.join("LegacyGame"), b"#!/bin/sh\n").unwrap();
    let reply = f.reader.call("library.list", json!({})).await.unwrap();
    let inputs = reply["games"][0]["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0]["id"], "game");
    assert_eq!(inputs[0]["label"], "Your own extracted game copy");
    assert_eq!(inputs[0]["kind"], "folder");
    assert_eq!(inputs[0]["role"], "game");
    assert_eq!(inputs[0]["optional"], false);
    assert_eq!(inputs[1]["id"], "update");
    assert_eq!(inputs[1]["label"], "Your title update");
    assert_eq!(inputs[1]["kind"], "any");
    assert_eq!(inputs[1]["role"], "update");
    assert_eq!(inputs[1]["optional"], true);

    let plan = f
        .reader
        .call(
            "launch.plan",
            launch_params(&f, "local", &["generic"], &f.game_input),
        )
        .await
        .unwrap();
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert!(
        argv.contains(&format!("--copy={}", f.game_input.display()).as_str()),
        "{argv:?}"
    );
}

#[tokio::test]
async fn session_started_removes_previous_release_only_for_this_repository() {
    let f = fixture();
    let previous = f.root.join("game.previous-release");
    fs::create_dir_all(&previous).unwrap();
    fs::write(previous.join("old"), b"old").unwrap();
    fs::write(
        f.state_dir.join("reader-state.json"),
        json!({"repository": "github.com/o/example"}).to_string(),
    )
    .unwrap();
    fs::write(previous.join(".mygs-recomp"), "github.com/other/example").unwrap();
    f.reader.call("session.started", json!({})).await.unwrap();
    assert!(
        previous.exists(),
        "another repository's previous release is kept"
    );
    fs::write(previous.join(".mygs-recomp"), "github.com/o/example\n").unwrap();
    f.reader.call("session.started", json!({})).await.unwrap();
    assert!(
        !previous.exists(),
        "this repository's previous release is removed"
    );
}

/// An unpacked AppImage in the game folder, as the installer leaves it.
fn unpacked_appimage(f: &Fixture, name: &str) -> PathBuf {
    let image = f.install.join("AppDir");
    fs::create_dir_all(image.join("usr/bin")).unwrap();
    fs::create_dir_all(image.join("usr/lib")).unwrap();
    fs::write(image.join("usr/bin/game"), b"game").unwrap();
    std::os::unix::fs::symlink("usr/bin/game", image.join("AppRun")).unwrap();
    unpacked_name(f, name);
    image
}

fn unpacked_name(f: &Fixture, name: &str) {
    fs::write(
        f.state_dir.join("reader-state.json"),
        json!({"appimage": name}).to_string(),
    )
    .unwrap();
}

async fn job_plan(f: &Fixture) -> anyhow::Result<Value> {
    f.reader.call("job.plan", plan_params(f, json!({}))).await
}

fn image_recomp(program: &str) -> Value {
    json!({
        "format": 1,
        "name": "Sample",
        "inputs": [{"id": "game", "label": "Game", "formats": [{"type": "file"}]}],
        "prepare": {"program": [program], "done": ["{data}/done"]},
        "start": {"program": [program], "args": ["--play"]}
    })
}

#[tokio::test]
async fn an_appimage_program_runs_apprun_with_appdir() {
    for (program, unpacked) in [
        ("Sample.AppImage", "Sample.AppImage"),
        ("Sample.AppImage", "Sample-1.2.3-x86_64.AppImage"),
        ("Sample-x86_64.AppImage", "sample-v2-linux-x86_64.AppImage"),
        (
            "Sample-Setup-x86_64.AppImage",
            "OTHER-PARTS-1.7.3-linux-x86_64.AppImage",
        ),
    ] {
        let f = fixture_with(&image_recomp(program));
        let image = unpacked_appimage(&f, unpacked);
        let text = |path: &Path| json!(path.to_string_lossy());
        let job = job_plan(&f).await.unwrap();
        fs::write(f.data.join("done"), b"").unwrap();
        let launch = f
            .reader
            .call(
                "launch.plan",
                launch_params(&f, "local", &[], &f.game_input),
            )
            .await
            .unwrap();
        for plan in [job, launch] {
            assert_eq!(plan["argv"][0], text(&image.join("AppRun")), "{plan}");
            assert_eq!(plan["cwd"], text(&f.install), "{plan}");
            assert_eq!(plan["env"]["APPDIR"], text(&image), "{plan}");
            assert_eq!(plan["env"]["OWD"], text(&f.install), "{plan}");
            assert_eq!(plan["env"]["ARGV0"], text(&f.install.join(unpacked)));
            assert!(plan["env"].get("LD_LIBRARY_PATH").is_none(), "{plan}");
        }
    }
}

#[tokio::test]
async fn a_program_inside_the_appimage_gets_its_libraries() {
    for program in ["usr/bin/game", "recomplauncher.sh"] {
        let f = fixture_with(&image_recomp(program));
        let image = unpacked_appimage(&f, "Sample.AppImage");
        fs::write(image.join("recomplauncher.sh"), b"script").unwrap();
        let plan = job_plan(&f).await.unwrap();
        assert_eq!(plan["argv"][0], json!(image.join(program)));
        assert_eq!(plan["env"]["APPDIR"], json!(image));
        assert_eq!(plan["env"]["LD_LIBRARY_PATH"], json!(image.join("usr/lib")));
    }
}

#[tokio::test]
async fn setup_shows_the_installed_files_label() {
    let mut value = image_recomp("Sample.AppImage");
    value["prepare"]["label"] = json!("Builds the game; nothing is downloaded");
    let f = fixture_with(&value);
    unpacked_appimage(&f, "Sample.AppImage");
    let plan = job_plan(&f).await.unwrap();
    assert_eq!(plan["label"], value["prepare"]["label"]);
}

#[tokio::test]
async fn an_appimage_program_stays_inside_its_folder() {
    let f = fixture_with(&image_recomp("Sample.AppImage"));
    let image = unpacked_appimage(&f, "Sample.AppImage");
    // A file the game made under the AppImage's name is not the program.
    fs::write(f.install.join("Sample.AppImage"), b"x").unwrap();
    let plan = job_plan(&f).await.unwrap();
    assert_eq!(plan["argv"][0], json!(image.join("AppRun")));
    fs::write(f.root.join("outside"), b"x").unwrap();
    fs::remove_file(image.join("AppRun")).unwrap();
    std::os::unix::fs::symlink("../../outside", image.join("AppRun")).unwrap();
    assert!(job_plan(&f).await.is_err());
}

#[tokio::test]
async fn an_appimage_that_is_not_in_the_release_falls_through() {
    let mut value = image_recomp("Sample-x86_64.AppImage");
    value["prepare"]["program"] = json!(["Sample.exe", "Sample-x86_64.AppImage", "Sample"]);
    async fn first(f: &Fixture) -> Value {
        let plan = job_plan(f).await.unwrap();
        assert_eq!(
            plan["env"].get("APPDIR").is_some(),
            plan["argv"][0] != json!(f.install.join("Sample"))
        );
        plan["argv"][0].clone()
    }
    // The release holds the plain program, with and without another AppImage beside it.
    let f = fixture_with(&value);
    fs::write(f.install.join("Sample"), b"game").unwrap();
    assert_eq!(first(&f).await, json!(f.install.join("Sample")));
    let image = unpacked_appimage(&f, "Sample-launcher.AppImage");
    assert_eq!(first(&f).await, json!(f.install.join("Sample")));
    // The listed one is there: it comes first.
    unpacked_name(&f, "Sample-1.0-x86_64.AppImage");
    assert_eq!(first(&f).await, json!(image.join("AppRun")));
}
