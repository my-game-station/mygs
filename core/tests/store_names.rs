//! The shared crates (`core/`, `platform/`) talk about "a store" and never
//! name one. Store names may appear only in the files listed here, each with its reason: the
//! Proton and Steam Linux Runtime tool code (Valve's runtime and its environment contract, not
//! the store), Valve controller hardware, and the store gaps that still have one named owner.
//! A file that no longer matches the scan must leave this list. An entry ending in `/` covers
//! every file under that directory, and at least one of them must still match.
use std::path::{Path, PathBuf};

const ALLOWED: &[(&str, &str)] = &[
    (
        "core/page/src/i18n/settings.rs",
        "Settings help text, kept word for word from the desktop: Steam owns the content it discovered",
    ),
    // Valve's runtime: Proton, the Steam Linux Runtime and their environment contract.
    (
        "platform/runners/src/support_runtime.rs",
        "Valve runtime: the Steam Linux Runtime (steamrt) downloads and their names",
    ),
    (
        "platform/runners/src/windows_launch.rs",
        "Valve runtime: Proton's STEAM_COMPAT_* and SteamAppId environment contract",
    ),
    (
        "platform/runners/src/tool_moves.rs",
        "Valve runtime: Proton's steamuser profile and the SteamAppId launch marker",
    ),
    (
        "platform/runners/src/outside_saves.rs",
        "Valve runtime: Proton's steamuser profile, in a test path",
    ),
    (
        "platform/runners/src/environment.rs",
        "Valve runtime: Proton's <compat-root>/pfx layout",
    ),
    (
        "platform/runners/src/migration.rs",
        "Valve runtime: Proton's compatibility root",
    ),
    (
        "platform/runners/src/anticheat.rs",
        "Valve runtime: the EAC and BattlEye Proton runtimes Valve ships in Steam libraries",
    ),
    (
        "platform/runners/src/compatibility.rs",
        "Valve runtime: Proton found in Steam libraries; tests of the migrated Epic runner files",
    ),
    (
        "platform/runners/tests/windows.rs",
        "Valve runtime: Proton's STEAM_COMPAT_* environment",
    ),
    (
        "platform/runners/tests/environment_migration.rs",
        "Valve runtime: Proton's STEAM_COMPAT_DATA_PATH prefix",
    ),
    (
        "input/myinput/tests/recognition_only.rs",
        "Valve runtime: the Steam Linux Runtime the input check runs under",
    ),
    (
        "platform/runners/src/runtime_overlay.rs",
        "Valve runtime: tests of the Proton overlay for the ProtonContext::Steam launch route",
    ),
    (
        "platform/runners/src/uninstall.rs",
        "Valve runtime: Proton's steamuser profile, where uninstall keeps the saves",
    ),
    (
        "platform/runners/src/windows_reset.rs",
        "Valve runtime: Proton's steamuser profile, kept across a prefix reset",
    ),
    // Valve's Steam Input API: the game's action manifest and the steamclient.so stand-in.
    (
        "input/steam-shim/",
        "Valve's Steam Input API: the steamclient.so stand-in answers SteamInput* interfaces by name",
    ),
    (
        "input/myinput/src/steam_actions.rs",
        "Valve's Steam Input API: a game's action manifest and In-Game Actions configuration",
    ),
    (
        "input/myinput/src/steam_actions_tests.rs",
        "Valve's Steam Input API: tests of the action manifest reader",
    ),
    (
        "input/myinput/src/mapping.rs",
        "Valve's Steam Input API: layouts send game actions through steam_actions",
    ),
    (
        "input/myinput/src/mapping_layout.rs",
        "Valve's Steam Input API: digital and analog game action bindings from steam_actions",
    ),
    // Valve hardware and its wire types.
    (
        "input/myinput/src/arrival.rs",
        "Valve controller type, not a store; wire value `steam`",
    ),
    (
        "core/src/controllers.rs",
        "Valve controller hardware: Steam Controller and Steam Deck device kinds in game metadata",
    ),
    (
        "input/myinput/src/lib.rs",
        "Valve controller hardware: the Steam Deck and Steam Controller trackpads",
    ),
    // Valve runtime and its persisted names.
    (
        "core/src/progress.rs",
        "Valve runtime: Proton's steamuser profile; the reader of the older steam_prefix record form",
    ),
    // Store gaps with a named owner.
    (
        "core/src/settings_registry.rs",
        "store-owned setting keys (group store) keep their stored keys and files; the stores list them in extras",
    ),
    (
        "core/src/log.rs",
        "log redaction must recognise the stores' account id fields",
    ),
    (
        "platform/extension/src/manifest.rs",
        "extension ids may not take the library sources MyGS reserves",
    ),
    (
        "platform/extension/tests/manifest.rs",
        "the reserved library source ids are refused",
    ),
    (
        "platform/extension/tests/install.rs",
        "the reserved library source ids are refused",
    ),
    (
        "platform/extension/tests/protocol.rs",
        "an extension game groups with a store game by its identity scheme",
    ),
    (
        "platform/runners/src/sweep.rs",
        "Valve runtime: the cleanup rule for Steam Linux Runtimes (steamrt) and Steam's own Proton versions",
    ),
    (
        "platform/runners/src/lib.rs",
        "the managed Legendary helper and its settings folder (Epic's runner settings migration)",
    ),
    (
        "platform/runners/tests/old_records.rs",
        "records of environments older versions imported from Steam",
    ),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") || name == "Cargo.toml" {
            out.push(path);
        }
    }
}

fn names_a_store(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("steam") || lower.contains("epic")
}

#[test]
fn shared_crates_name_no_store_outside_the_allow_list() {
    let root = root();
    let mut files = vec![];
    for dir in ["core", "platform", "input"] {
        sources(&root.join(dir), &mut files);
    }
    assert!(files.len() > 20, "the scan found too few files");
    let allows = |entry: &str, path: &str| {
        if entry.ends_with('/') {
            path.starts_with(entry)
        } else {
            path == entry
        }
    };
    let naming: Vec<String> = files
        .iter()
        // This scan names the stores it looks for.
        .filter(|path| !path.ends_with("core/tests/store_names.rs"))
        .filter(|path| names_a_store(&std::fs::read_to_string(path).unwrap()))
        .map(|path| {
            path.strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let unexpected: Vec<&String> = naming
        .iter()
        .filter(|path| !ALLOWED.iter().any(|(entry, _)| allows(entry, path)))
        .collect();
    assert!(unexpected.is_empty(), "store names in {unexpected:?}");
    let stale: Vec<&str> = ALLOWED
        .iter()
        .map(|(entry, _)| *entry)
        .filter(|entry| !naming.iter().any(|n| allows(entry, n)))
        .collect();
    assert!(stale.is_empty(), "no longer names a store: {stale:?}");
    for (path, reason) in ALLOWED {
        assert!(reason.len() > 10, "{path} needs a reason");
    }
}

#[test]
fn the_scan_catches_a_store_name() {
    assert!(names_a_store("call(\"steam.install\")"));
    assert!(names_a_store("EpicGames"));
    assert!(!names_a_store("store.install"));
}
