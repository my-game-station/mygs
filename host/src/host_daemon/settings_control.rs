//! `settings.*` control ops over the settings registry (5,
//! `mygs_library::settings_registry`). Values stay in the stores that hold them today; this
//! module only maps each registry key and scope to its store.
//!
//! - `settings.definitions`: the registry.
//! - `settings.resolve {gameId?, deviceId?, deviceValues?}`: every value with the scope it came
//!   from. Device values live on the device (the desktop's own file), so the device sends its
//!   own (`deviceValues`, keyed by registry key); per-game display values stored on this host
//!   (`compatibility-games.json` `play`) belong to this host's own device only.
//! - `settings.set {key, scope, gameId?, value}`: checked against the definition, written
//!   atomically by the store that owns the key (null unsets a per-game value), then published.
//! - `settings.changes {since}`: the changes after revision `since`. `complete: false` means
//!   some were dropped; resolve again.
use super::prefs::Preferences;
use super::{Shared, blocking};
use anyhow::{Context, Result, bail};
use mygs_library::settings_registry::{self as registry, Layers, Scope};
use mygs_store_contract::codes;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const RECENT: usize = 64;
const FILE_LIMIT: u64 = 4 * 1024 * 1024;

fn fail(error: impl Into<String>) -> Value {
    json!({"ok": false, "error": error.into()})
}

/// The folders the stores live in.
#[derive(Clone, Debug)]
pub struct Roots {
    /// The streaming profile (`streaming.ini`).
    pub profile: PathBuf,
    /// `<config>/mygs`: compatibility, downloads, `steam/`, `epic/`.
    pub config: PathBuf,
    /// `<data>`: `mygs/locations.json`.
    pub data: PathBuf,
}

impl Roots {
    fn steam(&self) -> PathBuf {
        // Steam and Epic settings files.
        self.config.join("steam")
    }
}

/// The store of one key at one scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loc {
    /// The device keeps it; the host never reads or writes it.
    Device,
    /// `streaming.ini`, by its `get-preferences` name.
    Prefs(&'static str),
    /// The download scheduler, by its `downloads.preferences` name.
    Downloads(&'static str),
    /// `compatibility.json`.
    Compat(&'static str),
    /// `compatibility-games.json <game>`.
    CompatGame(&'static str),
    /// `compatibility.json perf`.
    HostPerf(&'static str),
    /// `compatibility-games.json <game> perf`.
    GamePerf(&'static str),
    /// `compatibility.json` `version`: the default Proton for new games. A change pins the
    /// games that follow it first (`set_default_runtime`).
    DefaultRuntime,
    /// `compatibility-games.json <game>.play` (this host's own device).
    Play(&'static str),
    /// `<profile>/clients/<device>/game-values/<game>.json`: one device's own values for one
    /// game, by registry key. A paired device's display keys are kept here too.
    DeviceGame,
    SteamGamePolicy,
    SteamLanguage,
    SteamGameLanguage,
    Epic(&'static str),
    Locations,
}

fn location(key: &str, scope: Scope) -> Option<Loc> {
    use Loc::*;
    Some(match (key, scope) {
        (_, Scope::Device) => Device,
        ("host.quiet_while_streaming", _) => Prefs("quiet_while_streaming"),
        ("streaming.qos", _) => Prefs("qos"),
        ("streaming.keyframe_pacing", _) => Prefs("keyframe_pacing"),
        ("streaming.bitrate_meaning", _) => Prefs("bitrate_meaning"),
        ("hosting.name", _) => Prefs("host_name"),
        ("hosting.port", _) => Prefs("port"),
        ("hosting.media_port", _) => Prefs("media_port"),
        ("hosting.udp_batching", _) => Prefs("udp_batching"),
        ("hosting.internet_play", _) => Prefs("internet_play"),
        ("hosting.public_address", _) => Prefs("public_address"),
        ("hosting.bind", _) => Prefs("bind"),
        ("hosting.keep_awake", _) => Prefs("keep_awake"),
        ("hosting.remote_install", _) => Prefs("remote_install"),
        ("hosting.remote_uninstall", _) => Prefs("remote_uninstall"),
        ("hosting.log_level", _) => Prefs("log_level"),
        ("hosting.capture_resolution", _) => Prefs("resolution"),
        ("hosting.fps", _) => Prefs("fps"),
        ("hosting.bitrate", _) => Prefs("bitrate"),
        ("hosting.codec", _) => Prefs("codec"),
        ("hosting.encoder", _) => Prefs("encoder"),
        ("hosting.stream_priority", _) => Prefs("stream_priority"),
        ("hosting.encoder_probe", _) => Prefs("encoder_probe"),
        ("hosting.vbv_allowance", _) => Prefs("vbv_allowance"),
        ("hosting.min_frame_rate", _) => Prefs("min_frame_rate"),
        ("hosting.nvenc_spatial_aq", _) => Prefs("nvenc_spatial_aq"),
        ("hosting.nvenc_multipass", _) => Prefs("nvenc_multipass"),
        ("hosting.nvenc_backend", _) => Prefs("nvenc_backend"),
        ("hosting.nvenc_split_frame", _) => Prefs("nvenc_split_frame"),
        ("hosting.max_bitrate", _) => Prefs("max_bitrate"),
        ("hosting.max_resolution", _) => Prefs("max_resolution"),
        ("hosting.adapter", _) => Prefs("adapter"),
        ("hosting.fec", _) => Prefs("fec_enabled"),
        ("hosting.audio_codec", _) => Prefs("audio_codec"),
        ("hosting.local_audio", _) => Prefs("local_audio"),
        ("hosting.local_audio_sink", _) => Prefs("local_audio_sink"),
        ("hosting.show_local", _) => Prefs("show_local"),
        ("downloads.parallel", _) => Downloads("parallelDownloads"),
        ("downloads.pause_while_gaming", _) => Downloads("pauseWhileGaming"),
        ("downloads.automatic_updates", Scope::Game) => CompatGame("automaticUpdates"),
        ("downloads.automatic_updates", _) => Downloads("automaticUpdates"),
        ("game.channel", Scope::Game) => CompatGame("channel"),
        ("storage.default_location", _) => Locations,
        // The store-owned keys still map to their Steam and Epic files here; the
        // client shows them from each store's extras, and the files move behind
        // the stores with launch convergence.
        ("epic.legendary_executable", _) => Epic("legendaryExecutable"),
        ("language", Scope::Host) => SteamLanguage,
        ("language", Scope::Game) => SteamGameLanguage,
        ("steam.launch_mode", Scope::Game) => SteamGamePolicy,
        ("compatibility.default_runtime", _) => DefaultRuntime,
        ("compatibility.components", Scope::Host) => Compat("components"),
        ("compatibility.umu_executable", _) => Compat("umuExecutable"),
        ("compatibility.custom_runtimes", _) => Compat("customRunnerPaths"),
        ("compatibility.esync", _) => Compat("esync"),
        ("compatibility.fsync", _) => Compat("fsync"),
        ("compatibility.runtime", Scope::Game) => CompatGame("runtime"),
        ("compatibility.components", Scope::Game) => CompatGame("components"),
        ("compatibility.launch_arguments", Scope::Game) => CompatGame("extraArgs"),
        ("compatibility.environment_variables", Scope::Game) => CompatGame("env"),
        ("compatibility.environment", Scope::Game) => CompatGame("environmentId"),
        ("input.reserve_controllers", Scope::Game) => CompatGame("reserveControllers"),
        ("display.frame_generation_multiplier", Scope::Game) => {
            CompatGame("frameGenerationMultiplier")
        }
        ("display.game_fps_multiple", Scope::Game) => CompatGame("gameFpsMultiple"),
        ("input.virtual_pad", Scope::Game) => CompatGame("virtualPad"),
        ("input.pad_substitutions", Scope::Host) => Compat("padSubstitutions"),
        ("input.pad_mouse_hold", Scope::Game) => CompatGame("padMouseHold"),
        ("input.pad_mouse_hold", Scope::Host) => Compat("padMouseHold"),
        ("hosting.stream_notices", Scope::Host) => Compat("streamNotices"),
        ("display.resolution", Scope::GameOnDevice) => Play("resolution"),
        ("display.fps", Scope::GameOnDevice) => Play("fps"),
        ("display.refresh_rate", Scope::GameOnDevice) => Play("refreshRate"),
        ("display.vrr", Scope::GameOnDevice) => Play("vrr"),
        ("display.hdr", Scope::GameOnDevice) => Play("hdr"),
        ("perf.upscaling", Scope::Host) => HostPerf("upscaling"),
        ("perf.upscaling", Scope::Game) => GamePerf("upscaling"),
        ("perf.render_scale", Scope::Host) => HostPerf("renderScale"),
        ("perf.render_scale", Scope::Game) => GamePerf("renderScale"),
        ("perf.upscaler", Scope::Host) => HostPerf("upscaler"),
        ("perf.upscaler", Scope::Game) => GamePerf("upscaler"),
        ("perf.low_latency", Scope::Host) => HostPerf("lowLatency"),
        ("perf.low_latency", Scope::Game) => GamePerf("lowLatency"),
        ("perf.frame_generation", Scope::Host) => HostPerf("frameGeneration"),
        ("perf.frame_generation", Scope::Game) => GamePerf("frameGeneration"),
        ("display.aspect", Scope::GameOnDevice) => Play("aspect"),
        ("display.windowed", Scope::GameOnDevice) => Play("windowed"),
        ("display.hide_cursor", Scope::GameOnDevice) => Play("hideCursor"),
        ("input.controller", Scope::GameOnDevice) => Play("controller"),
        (key, Scope::GameOnDevice) if registry::DEVICE_GAME_KEYS.contains(&key) => DeviceGame,
        _ => return None,
    })
}

/// A JSON store as it is on disk; absent, linked, oversized or unreadable counts as none (the
/// owner of the store reports its own errors).
fn read_json(path: &Path) -> Option<Value> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > FILE_LIMIT {
        return None;
    }
    match serde_json::from_slice(&std::fs::read(path).ok()?) {
        Ok(value) => Some(value),
        Err(_) => {
            mygs_library::log::line(
                "settings",
                &format!("unreadable store ignored: {}", path.display()),
            );
            None
        }
    }
}

/// A game as the stores know it: the library id (`compatibility-games.json`) and the store's
/// own id (Steam app, Epic app name) found through the library.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameRef {
    pub id: String,
    pub source: String,
    pub source_id: String,
}

impl GameRef {
    /// `id` is the library id; an older `steam:<app>` id still names its Steam app.
    pub fn new(id: &str, games: &[mygs_library::LibraryGame]) -> Self {
        // Older steam:<app> setting ids and the Steam/Epic game references.
        if let Some(app) = id.strip_prefix("steam:") {
            return Self {
                id: mygs_library::sha256_hex(id),
                source: "steam".into(),
                source_id: app.into(),
            };
        }
        games.iter().find(|g| g.id == id).map_or_else(
            || Self {
                id: id.into(),
                ..Self::default()
            },
            |g| Self {
                id: id.into(),
                source: g.source.clone(),
                source_id: g.source_id.clone(),
            },
        )
    }

    fn steam(&self) -> Option<&str> {
        // Steam and Epic game references for their settings files.
        (self.source == crate::resolver::STEAM_SOURCE).then_some(self.source_id.as_str())
    }

    fn epic(&self) -> Option<&str> {
        // Steam and Epic game references for their settings files.
        (self.source == crate::resolver::EPIC_SOURCE).then_some(self.source_id.as_str())
    }
}

/// A MyGS language name as the Epic code its settings hold (null unsets).
fn epic_language(value: &Value) -> Result<Value> {
    match value.as_str() {
        None => Ok(Value::Null),
        Some(name) => Ok(json!(
            mygs_store_epic::language_code(name).context("Epic does not offer this language")?
        )),
    }
}

fn steam_app(game: Option<&GameRef>) -> Option<&str> {
    game?.steam()
}

/// The stored values the host holds, keyed by registry key. `downloads` is the scheduler's
/// `downloads.preferences` view; `device` is what the device sent for itself.
pub fn read_layers(
    roots: &Roots,
    game: Option<&GameRef>,
    this_device: bool,
    downloads: Option<&Value>,
    device: &Map<String, Value>,
) -> Layers {
    read_device_layers(roots, game, this_device, downloads, device, None)
}

/// `read_layers` with the device's own values for the game (`device_id`): its
/// `DeviceGame` keys, and its display keys when it is not this host's own device.
pub fn read_device_layers(
    roots: &Roots,
    game: Option<&GameRef>,
    this_device: bool,
    downloads: Option<&Value>,
    device: &Map<String, Value>,
    device_id: Option<&str>,
) -> Layers {
    let device_game = match (game, device_id) {
        (Some(game), Some(id)) => {
            crate::host_library::read_game_values(&roots.profile.join("clients"), id, &game.id)
                .unwrap_or_else(|error| {
                    mygs_library::log::line(
                        "settings",
                        &format!("device game values ignored: {error:#}"),
                    );
                    Map::new()
                })
        }
        _ => Map::new(),
    };
    let ini = roots.profile.join(super::prefs::FILE);
    let prefs = ini
        .exists()
        .then(|| Preferences::read(&ini).ok().map(|p| p.to_json()))
        .flatten();
    let compat = read_json(&roots.config.join("compatibility.json"));
    let game_record = game.and_then(|game| {
        read_json(&roots.config.join("compatibility-games.json"))
            .and_then(|mut all| all.get_mut(&game.id).map(Value::take))
    });
    let steam = roots.steam();
    let steam_content = read_json(&steam.join("content-settings.json"));
    let epic = read_json(&roots.config.join("epic/config.json"));
    let app = steam_app(game);
    let default_location = || {
        let file = mygs_library::layout::data(&roots.data).join("locations.json");
        super::locations::Locations::load(&file)
            .ok()
            .flatten()
            .and_then(|l| l.default_path().map(|p| json!(p)))
    };
    let field = |v: Option<&Value>, name: &str| v.and_then(|v| v.get(name)).cloned();
    let mut layers = Layers::default();
    for def in registry::definitions() {
        for store in &def.stores {
            let Some(loc) = location(&def.key, store.scope) else {
                continue;
            };
            let value = match loc {
                Loc::Device => device.get(&def.key).cloned(),
                Loc::Prefs(name) => field(prefs.as_ref(), name),
                Loc::Downloads(name) => field(downloads, name),
                Loc::Compat(name) => field(compat.as_ref(), name),
                // `latest:<family id>` or a path (families.rs); nothing stored reads as the
                // fresh default, Latest of the families.toml default family.
                Loc::DefaultRuntime => {
                    let config = match &compat {
                        Some(c) => serde_json::from_value(c.clone()).ok(),
                        None => Some(mygs_runners::CompatibilityConfig::default()),
                    };
                    config.map(|c| Value::from(mygs_runners::default_runtime_value(&c)))
                }
                Loc::CompatGame(name) => field(game_record.as_ref(), name),
                Loc::HostPerf(name) => field(compat.as_ref().and_then(|c| c.get("perf")), name),
                Loc::GamePerf(name) => {
                    field(game_record.as_ref().and_then(|g| g.get("perf")), name)
                }
                Loc::DeviceGame => device_game.get(&def.key).cloned(),
                Loc::Play(_) if !this_device => device_game.get(&def.key).cloned(),
                Loc::Play("resolution") => {
                    let play = game_record.as_ref().map(|g| &g["play"]);
                    play.and_then(|p| {
                        if p["followGame"] == true {
                            return Some("auto".to_owned());
                        }
                        if p["currentResolution"] == true {
                            return Some("current".to_owned());
                        }
                        Some(format!(
                            "{}x{}",
                            p["width"].as_u64()?,
                            p["height"].as_u64()?
                        ))
                    })
                    .map(Value::from)
                }
                Loc::Play(name) => field(game_record.as_ref().map(|g| &g["play"]), name),
                Loc::SteamGamePolicy => app.and_then(|app| {
                    field(
                        read_json(&steam.join(format!("game-policies/{app}.json"))).as_ref(),
                        "backend",
                    )
                }),
                Loc::SteamLanguage => field(steam_content.as_ref(), "language"),
                Loc::SteamGameLanguage if game.and_then(GameRef::epic).is_some() => {
                    let app = game.and_then(GameRef::epic).unwrap_or_default();
                    field(
                        read_json(&roots.config.join("epic/settings.json"))
                            .as_ref()
                            .and_then(|all| all.get(app)),
                        "language",
                    )
                    .map(|code| {
                        code.as_str()
                            .and_then(mygs_store_epic::language_name)
                            .map_or(code.clone(), Value::from)
                    })
                }
                Loc::SteamGameLanguage => app.and_then(|app| {
                    field(
                        read_json(&steam.join(format!("content-game-{app}.json"))).as_ref(),
                        "language",
                    )
                }),
                Loc::Epic(name) => field(epic.as_ref(), name),
                Loc::Locations => default_location(),
            };
            if let Some(value) = value.filter(|v| !v.is_null()) {
                layers.get_mut(store.scope).insert(def.key.clone(), value);
            }
        }
    }
    layers
}

/// Sets (or, for null, removes so the store's default applies) one field of a serde record.
fn patch<T: Serialize + DeserializeOwned>(record: &mut T, name: &str, value: &Value) -> Result<()> {
    let mut v = serde_json::to_value(&*record)?;
    let object = v.as_object_mut().context("not a record")?;
    if value.is_null() {
        object.remove(name);
    } else {
        object.insert(name.into(), value.clone());
    }
    *record = serde_json::from_value(v).context("invalid value for this store")?;
    Ok(())
}

/// Writes one value to a file store, each atomically and under the store's own lock.
fn write_file(roots: &Roots, loc: Loc, game: Option<&GameRef>, value: &Value) -> Result<()> {
    let game_id = || game.map(|g| g.id.as_str()).context("missing gameId");
    let app = || steam_app(game).context("not a Steam game");
    let steam = roots.steam();
    match loc {
        Loc::Compat(name) => {
            mygs_runners::update_compatibility_config(&roots.config, |c| patch(c, name, value))?;
        }
        Loc::CompatGame(name) => {
            mygs_runners::update_game_settings(&roots.config, game_id()?, |s| {
                // A shared environment's games use the default compatibility tool, and
                // a game has no own Latest: Default or one installed version.
                if name == "runtime"
                    && !value.is_null()
                    && ((value["version"] == "latest" && value["defaultRunner"] != "native")
                        || s.environment_id
                            .as_deref()
                            .is_some_and(mygs_runners::shared_environment))
                {
                    bail!(codes::INVALID_REQUEST);
                }
                patch(s, name, value)
            })?;
        }
        Loc::HostPerf(name) => {
            mygs_runners::update_compatibility_config(&roots.config, |c| {
                patch(&mut c.perf, name, value)
            })?;
        }
        Loc::GamePerf(name) => {
            mygs_runners::update_game_settings(&roots.config, game_id()?, |s| {
                patch(&mut s.perf, name, value)
            })?;
        }
        Loc::Play(name) => {
            mygs_runners::update_game_settings(&roots.config, game_id()?, |s| {
                let mut play = s.play.take().unwrap_or_default();
                if name == "resolution" {
                    let (width, height) = match value.as_str() {
                        Some(text) if text != "current" && text != "auto" => {
                            let (w, h) = text.split_once('x').context("invalid resolution")?;
                            (json!(w.parse::<u32>()?), json!(h.parse::<u32>()?))
                        }
                        _ => (Value::Null, Value::Null),
                    };
                    patch(&mut play, "width", &width)?;
                    patch(&mut play, "height", &height)?;
                    let current = (value == "current").then_some(true);
                    patch(&mut play, "currentResolution", &json!(current))?;
                    // Follow the game.
                    let follow = (value == "auto").then_some(true);
                    patch(&mut play, "followGame", &json!(follow))?;
                } else {
                    patch(&mut play, name, value)?;
                }
                s.play = (serde_json::to_value(&play)? != json!({})).then_some(play);
                Ok(())
            })?;
        }
        Loc::SteamGamePolicy => mygs_store_steam::policy::save_game_preference(
            &steam,
            app()?,
            serde_json::from_value(value.clone())?,
        )?,
        Loc::SteamLanguage => {
            let mut settings = mygs_store_steam::content::load(&steam)?;
            settings.language = value.as_str().context("Choose a language")?.into();
            mygs_store_steam::content::save(&steam, serde_json::to_value(settings)?)?;
        }
        Loc::SteamGameLanguage => {
            mygs_store_steam::content::save_game(&steam, app()?, value.clone())?;
        }
        _ => bail!("set-elsewhere"),
    }
    Ok(())
}

/// Sets one value of a `DeviceGame` map; null removes it, so the general setting applies.
pub(crate) fn set_value(values: &mut Map<String, Value>, key: &str, value: Value) {
    if value.is_null() {
        values.remove(key);
    } else {
        values.insert(key.into(), value);
    }
}

/// The default Proton for new games (`latest`, `latest:<family id>` or an installed Proton's
/// path). The games in `games` that follow the current default are pinned to the version they
/// run on now, then the default changes (design/compatibility-page.md).
fn set_default_runtime(roots: &Roots, games: &[String], value: &Value) -> Result<Vec<String>> {
    // A reset (null) goes back to the fresh default.
    let fresh = mygs_runners::default_runtime_value(&Default::default());
    let version = match value {
        Value::Null => fresh.as_str(),
        value => value.as_str().context("Choose a Proton version")?,
    };
    mygs_runners::pin_then_set_default(&roots.config, games, version)
}

/// The recent changes, numbered from 1.
#[derive(Default)]
pub struct SettingsEvents(Mutex<(u64, VecDeque<Value>)>);

impl SettingsEvents {
    pub fn publish(&self, mut change: Value) -> u64 {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (revision, recent) = &mut *guard;
        *revision += 1;
        change["revision"] = json!(*revision);
        recent.push_back(change);
        if recent.len() > RECENT {
            recent.pop_front();
        }
        *revision
    }

    pub fn since(&self, since: u64) -> Value {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (revision, recent) = &*guard;
        let oldest = recent
            .front()
            .and_then(|c| c["revision"].as_u64())
            .unwrap_or(revision + 1);
        let changes: Vec<&Value> = recent
            .iter()
            .filter(|c| c["revision"].as_u64().is_some_and(|r| r > since))
            .collect();
        json!({"ok": true, "revision": revision, "changes": changes,
            "complete": since >= *revision || since + 1 >= oldest})
    }

    pub fn revision(&self) -> u64 {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0
    }
}

pub(crate) fn roots(shared: &Shared) -> Roots {
    Roots {
        profile: shared.options.profile.clone(),
        config: shared.stores.root().to_path_buf(),
        data: shared.options.library.data_home.clone(),
    }
}

fn game_arg(request: &Map<String, Value>) -> Result<Option<String>, Value> {
    match request.get("gameId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id))
            if !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b)) =>
        {
            Ok(Some(id.clone()))
        }
        Some(_) => Err(fail("Invalid game")),
    }
}

/// Whether `deviceId` (absent: this host) names this host's own device.
fn this_device(shared: &Shared, request: &Map<String, Value>) -> Result<bool, Value> {
    match request.get("deviceId") {
        None | Some(Value::Null) => Ok(true),
        Some(Value::String(id)) => {
            Ok(super::lock(&shared.local_owner).as_deref() == Some(id.as_str()))
        }
        Some(_) => Err(fail("Invalid device")),
    }
}

/// The game behind a `gameId`, through the host library.
async fn game_ref(shared: &Shared, game: Option<String>) -> Option<GameRef> {
    let id = game?;
    let games = shared.library.0.lock().await.games();
    Some(GameRef::new(&id, &games))
}

/// The display a local launch gets when its request names none (a start from the control
/// socket, not the app), so every local game plays in Streamscope.
pub(crate) async fn local_target(shared: &Shared, game: &str) -> crate::StreamTarget {
    let game = game_ref(shared, Some(game.to_owned()))
        .await
        .unwrap_or_default();
    let roots = roots(shared);
    blocking(move || {
        let size = mss_media::native_screen_size().unwrap_or((1920, 1080));
        local_target_at(&roots, &game, size)
    })
    .await
}

/// This host's own Window choice for the game, at `size` (this machine's screen, else
/// 1920x1080) and the desktop's default frame rate. The game's own Resolution and FPS replace
/// them at launch (`standard_output`). The device-wide Window choice is kept by the app, so a
/// launch without it follows only the per-game choice here.
fn local_target_at(
    roots: &Roots,
    game: &GameRef,
    (width, height): (u32, u32),
) -> crate::StreamTarget {
    let layers = read_layers(roots, Some(game), true, None, &Map::new());
    let windowed = registry::find("display.windowed")
        .is_some_and(|def| registry::resolve(def, &layers).value == json!(true));
    let fps = registry::find("display.fps")
        .and_then(|def| def.default_for("desktop").as_u64())
        .unwrap_or(60);
    serde_json::from_value(
        json!({"width": width, "height": height, "fps": fps, "fullscreen": !windowed}),
    )
    .expect("a valid local target")
}

pub(crate) async fn download_view(shared: &Arc<Shared>) -> Option<Value> {
    let reply = super::stores::handle(shared, "downloads.preferences.get", &Map::new()).await;
    (reply["ok"] == true).then(|| reply["result"].clone())
}

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    match kind {
        "settings.definitions" => {
            let mut reply = registry::definitions_json();
            reply["ok"] = json!(true);
            reply
        }
        "settings.resolve" => {
            let revision = shared.settings_events.revision();
            match resolved(shared, request).await {
                Ok(values) => json!({"ok": true, "revision": revision, "values": values}),
                Err(reply) => reply,
            }
        }
        "settings.set" => set(shared, request).await,
        "settings.changes" => match request.get("since").map(Value::as_u64) {
            None => shared.settings_events.since(0),
            Some(Some(since)) => shared.settings_events.since(since),
            Some(None) => fail("Invalid revision"),
        },
        _ => fail("unknown-request"),
    }
}

/// The `settings.resolve` rows (`{key: {value, source}}`) for `{gameId?, deviceId?,
/// deviceValues?}`, or the refusal reply.
pub(super) async fn resolved(
    shared: &Arc<Shared>,
    request: &Map<String, Value>,
) -> Result<Map<String, Value>, Value> {
    let (game, this_device) = match (game_arg(request), this_device(shared, request)) {
        (Ok(game), Ok(this)) => (game, this),
        (Err(e), _) | (_, Err(e)) => return Err(e),
    };
    let device = match request.get("deviceValues") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(values)) => values.clone(),
        Some(_) => return Err(fail("Invalid device values")),
    };
    let device_id = match request.get("deviceId").and_then(Value::as_str) {
        Some(id) => Some(id.to_owned()),
        None => super::lock(&shared.local_owner).clone(),
    };
    let (game, library_game) = if let Some(id) = game {
        let games = shared.library.0.lock().await.games();
        let game = GameRef::new(&id, &games);
        let library_game = games.into_iter().find(|g| g.id == game.id);
        (Some(game), library_game)
    } else {
        (None, None)
    };
    let downloads = download_view(shared).await;
    let roots = roots(shared);
    let data = mygs_library::layout::data(&shared.options.library.data_home);
    let mut values = blocking(move || {
        let mut values = registry::resolve_all(&read_device_layers(
            &roots,
            game.as_ref(),
            this_device,
            downloads.as_ref(),
            &device,
            device_id.as_deref(),
        ));
        // What Automatic picks for this game when its list decides.
        if let Some(library_game) = &library_game
            && let Some(kind) = crate::controller_support::automatic(&data, library_game)
            && let Some(row) = values.get_mut(VIRTUAL_PAD).and_then(Value::as_object_mut)
        {
            row.insert("automatic".into(), json!(kind));
        }
        values
    })
    .await;
    drop_shared_runtime(&mut values);
    Ok(values)
}

/// The run-time choices of `values_from` settings, as the desktop listed them: for the
/// default Proton, Latest of every family (installed or not), then each installed Proton
/// by version. The other `values_from` settings list none in Settings (stage 1 shows them
/// read-only).
pub(super) async fn options_for(shared: &Arc<Shared>) -> BTreeMap<String, Vec<registry::Choice>> {
    let root = roots(shared).config;
    let runners = blocking(move || {
        mygs_runners::CompatibilityConfig::load(&root)
            .and_then(|config| config.catalogue())
            .unwrap_or_default()
    })
    .await;
    let latest = mygs_runners::families().iter().map(|f| registry::Choice {
        value: json!(format!("latest:{}", f.id)),
        label: format!("Latest {}", f.name),
    });
    let installed = runners
        .into_iter()
        .filter(|r| r.kind == mygs_runners::RunnerKind::Proton)
        .map(|r| registry::Choice {
            value: json!(r.path.to_string_lossy()),
            label: r.version,
        });
    BTreeMap::from([(
        "compatibility.default_runtime".to_owned(),
        latest.chain(installed).collect(),
    )])
}

/// A game in a shared environment has no Compatibility tool row: it uses the default.
fn drop_shared_runtime(values: &mut Map<String, Value>) {
    if values
        .get("compatibility.environment")
        .and_then(|row| row["value"].as_str())
        .is_some_and(mygs_runners::shared_environment)
    {
        values.remove("compatibility.runtime");
    }
}

async fn set(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let game = match game_arg(request) {
        Ok(game) => game,
        Err(e) => return e,
    };
    let (Some(key), Some(scope)) = (
        request.get("key").and_then(Value::as_str),
        request
            .get("scope")
            .and_then(|s| serde_json::from_value::<Scope>(s.clone()).ok()),
    ) else {
        return fail("Invalid setting");
    };
    let Some(value) = request.get("value") else {
        return fail("Invalid setting");
    };
    let write = match prepare_write(key, scope, game.is_some(), value) {
        Ok(write) => write,
        Err(code) => return fail(code),
    };
    let this_device = match this_device(shared, request) {
        Ok(this_device) => this_device,
        Err(reply) => return reply,
    };
    // A paired device's display keys are its own values, not this host's play record.
    let mut write = write;
    if matches!(write.loc, Loc::Play(_)) && !this_device {
        write.loc = Loc::DeviceGame;
    }
    if let Err(code) = write.check_device(this_device) {
        return fail(code);
    }
    write.device = match request.get("deviceId").and_then(Value::as_str) {
        Some(id) => Some(id.to_owned()),
        None => super::lock(&shared.local_owner).clone(),
    };
    let target = game_ref(shared, game.clone()).await;
    write.apply(shared, game.as_deref(), target).await
}

pub(crate) struct PreparedWrite {
    key: &'static str,
    scope: Scope,
    loc: Loc,
    value: Value,
    stored: Value,
    /// The device whose `DeviceGame` values a write changes.
    device: Option<String>,
}

/// Validate without touching any settings store so a whole page section can be preflighted.
pub(crate) fn prepare_write(
    key: &str,
    scope: Scope,
    per_game: bool,
    value: &Value,
) -> Result<PreparedWrite, &'static str> {
    let (def, value) = registry::check_write(key, scope, per_game, value).map_err(|r| r.code())?;
    let loc = location(key, scope).ok_or("set-elsewhere")?;
    let stored = if value.is_null() && !scope.per_game() {
        def.default.clone()
    } else {
        value.clone()
    };
    Ok(PreparedWrite {
        key: &def.key,
        scope,
        loc,
        value,
        stored,
        device: None,
    })
}

impl PreparedWrite {
    pub(crate) fn check_device(&self, this_device: bool) -> Result<(), &'static str> {
        match self.loc {
            Loc::Play(_) if !this_device => Err("out-of-scope"),
            Loc::Device => Err("device-owned"),
            Loc::Locations => Err("set-elsewhere"),
            _ => Ok(()),
        }
    }

    pub(crate) fn check_target(&self, target: Option<&GameRef>) -> Result<()> {
        match self.loc {
            Loc::SteamGameLanguage if target.and_then(GameRef::epic).is_some() => {
                epic_language(&self.stored)?;
            }
            Loc::SteamGameLanguage | Loc::SteamGamePolicy => {
                steam_app(target).context("not a Steam game")?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Write against the validated game snapshot, keeping each existing file owner and event.
    pub(crate) async fn apply(
        self,
        shared: &Arc<Shared>,
        game: Option<&str>,
        target: Option<GameRef>,
    ) -> Value {
        let Self {
            key,
            scope,
            loc,
            value,
            stored,
            device,
        } = self;
        let epic = target.as_ref().and_then(GameRef::epic);
        let written = match loc {
            Loc::Prefs(name) => {
                let mut patch = Map::new();
                patch.insert(name.into(), stored);
                let reply = super::control::set_preferences(shared, &patch).await;
                if reply["ok"] != true {
                    return reply;
                }
                Ok(())
            }
            Loc::Downloads(name) => {
                let Some(mut current) = download_view(shared).await else {
                    return fail("Downloads are unavailable");
                };
                current[name] = stored;
                let mut payload = Map::new();
                payload.insert("preferences".into(), current);
                let reply =
                    super::stores::handle(shared, "downloads.preferences.save", &payload).await;
                if reply["ok"] != true {
                    return reply;
                }
                Ok(())
            }
            Loc::SteamGameLanguage if epic.is_some() => {
                let app = epic.unwrap_or_default();
                let written = async {
                    let language = epic_language(&stored)?;
                    shared
                        .stores
                        .epic_service()?
                        .request(
                            "settings.language",
                            json!({"app_name": app, "language": language}),
                        )
                        .await
                        .map(|_| ())
                };
                written.await
            }
            Loc::DefaultRuntime => {
                let (roots, games) = (roots(shared), super::stores::pinnable_games(shared).await);
                let written = blocking(move || {
                    let pinned = set_default_runtime(&roots, &games, &stored)?;
                    if !pinned.is_empty() {
                        mygs_library::log::line(
                            "settings",
                            &format!("default_runtime pinned_games={}", pinned.len()),
                        );
                    }
                    Ok(())
                })
                .await;
                // A "Latest <family>" main with no build of its own downloads its newest now.
                if written.is_ok() {
                    let (tools, quiet) =
                        (shared.stores.tools.clone(), shared.hosting.quiet.clone());
                    tokio::spawn(async move {
                        quiet.wait().await;
                        tools.queue_automatic_updates().await
                    });
                }
                written
            }
            Loc::DeviceGame => {
                let (Some(device), Some(game)) = (device, target.as_ref().map(|t| t.id.clone()))
                else {
                    return fail("device-unknown");
                };
                let (clients, stored) = (roots(shared).profile.join("clients"), value.clone());
                blocking(move || {
                    crate::host_library::update_game_values(&clients, &device, &game, |values| {
                        set_value(values, key, stored)
                    })
                    .map(|_| ())
                })
                .await
            }
            loc => {
                let (roots, target) = (roots(shared), target.clone());
                blocking(move || write_file(&roots, loc, target.as_ref(), &stored)).await
            }
        };
        if let Err(error) = written {
            let text = format!("{error:#}");
            mygs_library::log::line(
                "settings",
                &format!("set {key} failed: {}", mygs_library::log::redact(&text)),
            );
            return fail(text);
        }
        if key == VIRTUAL_PAD {
            retype_running(shared, target.as_ref());
        }
        if key.starts_with("compatibility.") {
            super::follow_tool::prepare_changed(shared, "setting changed");
        }
        let revision = shared
            .settings_events
            .publish(json!({"key": key, "scope": scope, "gameId": game, "value": value}));
        json!({"ok": true, "revision": revision})
    }
}

/// The game's controller type: per game only, written by the owner or a paired
/// device (`game_values`), and applied to the running game at once.
pub(crate) const VIRTUAL_PAD: &str = "input.virtual_pad";

/// When `game` runs here, its virtual controllers are rebuilt to its saved type by the
/// stream worker. Changes are sent one at a time, each with the value saved last, so the
/// worker never ends on an older one. The save stands whatever the rebuild does; a failure
/// is logged.
fn retype_running(shared: &Arc<Shared>, game: Option<&GameRef>) {
    let Some(game) = game.filter(|g| shared.running_game().as_deref() == Some(g.id.as_str()))
    else {
        return;
    };
    if shared.hosting.view().state != super::supervise::State::Ready {
        return;
    }
    let (shared, game) = (shared.clone(), game.clone());
    tokio::spawn(async move {
        let _one = shared.retype_lock.lock().await;
        let roots = roots(&shared);
        let read = game.clone();
        let value = blocking(move || {
            let layers = read_layers(&roots, Some(&read), false, None, &Map::new());
            registry::find(VIRTUAL_PAD).map(|def| registry::resolve(def, &layers).value)
        })
        .await;
        // Automatic falls back to the game's list, which the running game keeps.
        let request =
            json!({"op": "controller-virtual-pad", "game": game.id, "virtual_pad": value});
        let socket = &shared.paths.management;
        let timeout = shared.options.timing.management_timeout;
        let failed = match super::supervise::management(socket, &request, timeout).await {
            Ok(reply) if reply["ok"] == true || reply["error"] == "not_running" => return,
            Ok(reply) => reply["error"].as_str().unwrap_or("unknown").to_owned(),
            Err(error) => format!("{error:#}"),
        };
        mygs_library::log::line(
            "settings",
            &format!(
                "controller type not applied live: {}",
                mygs_library::log::redact(&failed)
            ),
        );
    });
}

/// Whether the host may mark media packets for QoS on home-network routes.
pub fn media_qos_auto(profile: &std::path::Path) -> bool {
    super::prefs::Preferences::read(&profile.join(super::prefs::FILE))
        .unwrap_or_default()
        .qos
        == "auto"
}

/// The UDP media port of streams and the connection test: `hosting.media_port` when stored,
/// else the QUIC port plus one (0: random).
pub fn media_port(profile: Option<&std::path::Path>, quic_port: u16) -> u16 {
    let stored = profile.map_or(0, |profile| {
        super::prefs::Preferences::read(&profile.join(super::prefs::FILE))
            .unwrap_or_default()
            .media_port
    });
    match u16::try_from(stored) {
        Ok(port) if port != 0 => port,
        _ if quic_port == 0 => 0,
        _ => quic_port.wrapping_add(1),
    }
}

/// Whether oversized frames may spread over a full frame time (`streaming.keyframe_pacing` Auto).
pub fn burst_pacing_auto(profile: &std::path::Path) -> bool {
    super::prefs::Preferences::read(&profile.join(super::prefs::FILE))
        .unwrap_or_default()
        .keyframe_pacing
        != "half_frame"
}

/// Whether UDP media batches each pacing slot (`hosting.udp_batching` Auto).
pub fn udp_batching_auto(profile: &std::path::Path) -> bool {
    super::prefs::Preferences::read(&profile.join(super::prefs::FILE))
        .unwrap_or_default()
        .udp_batching
        == "auto"
}

/// Whether a manual bitrate is the whole wire budget (`streaming.bitrate_meaning` Total).
pub fn bitrate_total(profile: &std::path::Path) -> bool {
    super::prefs::Preferences::read(&profile.join(super::prefs::FILE))
        .unwrap_or_default()
        .bitrate_meaning
        == "total"
}

/// Whether the host answers peers outside the LAN and shared VPNs (`hosting.internet_play`).
pub fn internet_play(profile: &std::path::Path) -> bool {
    super::prefs::Preferences::read(&profile.join(super::prefs::FILE))
        .unwrap_or_default()
        .internet_play
}

/// The streaming worker's authenticated status exposes this host-owned setting to receivers.
pub fn quiet_while_streaming(profile: &std::path::Path) -> bool {
    super::prefs::Preferences::read(&profile.join(super::prefs::FILE))
        .unwrap_or_default()
        .quiet_while_streaming
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn remote_switches_save_to_the_prefs_the_gate_reads() {
        for (key, name, install) in [
            ("hosting.remote_install", "remote_install", true),
            ("hosting.remote_uninstall", "remote_uninstall", false),
        ] {
            assert_eq!(location(key, Scope::Host), Some(Loc::Prefs(name)));
            let patch = Map::from_iter([(name.to_owned(), json!(false))]);
            let saved = super::super::prefs::Preferences::default()
                .patched(&patch)
                .unwrap();
            let text = saved.render("");
            let read = super::super::prefs::Preferences::parse(&text);
            assert!(super::super::remote_jobs::refuses_remote(
                &Ok(read),
                install
            ));
        }
    }
    use mygs_library::settings_registry::Source;

    const GAME: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

    fn roots() -> (tempfile::TempDir, Roots) {
        let dir = tempfile::tempdir().unwrap();
        let roots = Roots {
            profile: dir.path().join("profile"),
            config: dir.path().join("config/mygs"),
            data: dir.path().join("data"),
        };
        for d in [&roots.profile, &roots.config, &roots.steam()] {
            std::fs::create_dir_all(d).unwrap();
        }
        (dir, roots)
    }

    fn g(id: &str) -> GameRef {
        GameRef::new(id, &[])
    }

    fn put(path: &Path, value: Value) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    }

    fn resolved(layers: &Layers, key: &str) -> (Value, Source) {
        let r = registry::resolve(registry::find(key).unwrap(), layers);
        (r.value, r.source)
    }

    #[test]
    fn the_controller_type_is_set_for_one_game_by_the_owner_or_a_paired_device() {
        let (_dir, roots) = roots();
        let game = g(GAME);
        for this_device in [true, false] {
            let write = prepare_write(VIRTUAL_PAD, Scope::Game, true, &json!("xbox")).unwrap();
            assert_eq!(write.check_device(this_device), Ok(()));
        }
        for scope in [Scope::Host, Scope::Device, Scope::GameOnDevice] {
            let refused = prepare_write(VIRTUAL_PAD, scope, scope.per_game(), &json!("xbox"));
            assert_eq!(refused.err(), Some("out-of-scope"), "{scope:?}");
        }
        // A host-wide value from before this change is ignored; null puts Automatic back.
        put(
            &roots.config.join("compatibility.json"),
            json!({"virtualPad": "xbox"}),
        );
        let per_game = location(VIRTUAL_PAD, Scope::Game).unwrap();
        let current = || {
            resolved(
                &read_layers(&roots, Some(&game), false, None, &Map::new()),
                VIRTUAL_PAD,
            )
        };
        assert_eq!(current(), (json!("auto"), Source::Default));
        write_file(&roots, per_game, Some(&game), &json!("dualsense")).unwrap();
        assert_eq!(current(), (json!("dualsense"), Source::Game));
        write_file(&roots, per_game, Some(&game), &Value::Null).unwrap();
        assert_eq!(current(), (json!("auto"), Source::Default));
    }

    #[test]
    fn pad_mouse_hold_game_write_and_reset_follow_the_registry() {
        let (_dir, roots) = roots();
        let game = g(GAME);
        let key = "input.pad_mouse_hold";
        let host = location(key, Scope::Host).unwrap();
        let per_game = location(key, Scope::Game).unwrap();
        write_file(&roots, host, None, &json!(true)).unwrap();
        write_file(&roots, per_game, Some(&game), &json!(false)).unwrap();
        let current = || {
            resolved(
                &read_layers(&roots, Some(&game), true, None, &Map::new()),
                key,
            )
        };
        assert_eq!(current(), (json!(false), Source::Game));
        write_file(&roots, per_game, Some(&game), &Value::Null).unwrap();
        assert_eq!(current(), (json!(true), Source::Host));
    }

    #[test]
    fn a_devices_own_values_for_a_game_shadow_its_general_values() {
        let (_dir, roots) = roots();
        let game = g(GAME);
        let device = "0b7c2f3e-1a2b-4c5d-8e9f-001122334455";
        let other = "1b7c2f3e-1a2b-4c5d-8e9f-001122334455";
        let clients = roots.profile.join("clients");
        assert_eq!(
            location("streaming.video_codec", Scope::GameOnDevice),
            Some(Loc::DeviceGame)
        );
        assert_eq!(
            location("streaming.video_codec", Scope::Device),
            Some(Loc::Device)
        );
        crate::host_library::update_game_values(&clients, device, GAME, |v| {
            set_value(v, "streaming.video_codec", json!("h264"));
            set_value(v, "display.fps", json!(120));
        })
        .unwrap();
        let general = Map::from_iter([("streaming.video_codec".into(), json!("hevc"))]);
        let paired = read_device_layers(&roots, Some(&game), false, None, &general, Some(device));
        assert_eq!(
            resolved(&paired, "streaming.video_codec"),
            (json!("h264"), Source::GameOnDevice)
        );
        // A paired device's display key is its own value too, not this host's play record.
        assert_eq!(
            resolved(&paired, "display.fps"),
            (json!(120), Source::GameOnDevice)
        );
        let someone = read_device_layers(&roots, Some(&game), false, None, &general, Some(other));
        assert_eq!(
            resolved(&someone, "streaming.video_codec"),
            (json!("hevc"), Source::Device)
        );
        // Null puts the general setting back.
        crate::host_library::update_game_values(&clients, device, GAME, |v| {
            set_value(v, "streaming.video_codec", Value::Null)
        })
        .unwrap();
        let reset = read_device_layers(&roots, Some(&game), false, None, &general, Some(device));
        assert_eq!(
            resolved(&reset, "streaming.video_codec"),
            (json!("hevc"), Source::Device)
        );
        // A corrupt file is refused, never replaced.
        let file = clients
            .join(device)
            .join("game-values")
            .join(format!("{GAME}.json"));
        std::fs::write(&file, b"not json").unwrap();
        assert!(crate::host_library::update_game_values(&clients, device, GAME, |_| {}).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"not json");
    }

    #[test]
    fn standard_stores_round_trip_and_preserve_old_play() {
        let (_dir, roots) = roots();
        let game = g(GAME);
        let game_file = roots.config.join("compatibility-games.json");
        put(
            &game_file,
            json!({GAME: {"play": {"width": 2560, "height": 1440, "fps": 90}}}),
        );
        put(
            &roots.config.join("compatibility.json"),
            json!({"perf": {"renderScale": 77}}),
        );
        let write = |key, scope: Scope, value| {
            let target = scope.per_game().then_some(&game);
            let (def, value) = registry::check_write(key, scope, target.is_some(), &value).unwrap();
            write_file(&roots, location(&def.key, scope).unwrap(), target, &value).unwrap();
        };
        write("perf.render_scale", Scope::Game, json!(67));
        write("perf.upscaling", Scope::Game, json!(true));
        write("display.refresh_rate", Scope::GameOnDevice, json!(144));
        write("display.vrr", Scope::GameOnDevice, json!(false));

        let layers = read_layers(&roots, Some(&game), true, None, &Map::new());
        assert_eq!(
            resolved(&layers, "perf.render_scale"),
            (json!(67), Source::Game)
        );
        assert_eq!(
            resolved(&layers, "perf.upscaling"),
            (json!(true), Source::Game)
        );
        for (key, value) in [
            ("display.resolution", json!("2560x1440")),
            ("display.fps", json!(90)),
            ("display.refresh_rate", json!(144)),
            ("display.vrr", json!(false)),
        ] {
            assert_eq!(resolved(&layers, key), (value, Source::GameOnDevice));
        }
        let record = read_json(&game_file).unwrap();
        assert_eq!(record[GAME]["play"]["vrr"], false);

        let other = read_layers(&roots, Some(&game), false, None, &Map::new());
        assert!(other.game_on_device.is_empty());
        assert_eq!(
            resolved(&other, "perf.render_scale"),
            (json!(67), Source::Game)
        );

        write("perf.render_scale", Scope::Game, Value::Null);
        write("display.refresh_rate", Scope::GameOnDevice, Value::Null);
        write("perf.low_latency", Scope::Host, json!("boost"));
        let layers = read_layers(&roots, Some(&game), true, None, &Map::new());
        assert_eq!(
            resolved(&layers, "perf.render_scale"),
            (json!(77), Source::Host)
        );
        assert_eq!(
            resolved(&layers, "perf.low_latency"),
            (json!("boost"), Source::Host)
        );
        assert_eq!(
            resolved(&layers, "display.refresh_rate"),
            (Value::Null, Source::Default)
        );
    }

    /// Files a P3 host already has, byte for byte.
    fn fixtures(roots: &Roots) -> Vec<PathBuf> {
        Preferences {
            port: 50000,
            host_name: "Den".into(),
            ..Default::default()
        }
        .write(&roots.profile.join(super::super::prefs::FILE))
        .unwrap();
        put(
            &roots.config.join("compatibility.json"),
            json!({"umuExecutable": "/opt/umu/umu-run", "esync": false}),
        );
        put(
            &roots.config.join("compatibility-games.json"),
            json!({GAME: {"extraArgs": ["-dx11"], "environmentId": "env-1",
                "play": {"width": 2560, "height": 1440, "fps": 120, "aspect": "fill"}}}),
        );
        put(
            &roots.steam().join("launch-policy.json"),
            json!({"backend": "standalone"}),
        );
        put(
            &roots.steam().join("game-policies/620.json"),
            json!({"backend": "hybrid"}),
        );
        put(
            &roots.steam().join("content-game-620.json"),
            json!({"language": "german"}),
        );
        vec![
            roots.profile.join(super::super::prefs::FILE),
            roots.config.join("compatibility.json"),
            roots.config.join("compatibility-games.json"),
            roots.steam().join("launch-policy.json"),
        ]
    }

    #[test]
    fn every_store_of_every_setting_has_a_location() {
        for def in registry::definitions() {
            for store in &def.stores {
                assert!(
                    location(&def.key, store.scope).is_some(),
                    "{} at {:?} has no store mapping",
                    def.key,
                    store.scope
                );
            }
        }
    }

    #[test]
    fn a_local_launch_without_a_target_gets_this_hosts_window_choice() {
        let (_dir, roots) = roots();
        let target = local_target_at(&roots, &g(GAME), (2560, 1440));
        assert_eq!((target.width, target.height), (2560, 1440));
        assert!(target.validate_local().is_ok());
        assert_eq!(target.fullscreen, Some(true));
        put(
            &roots.config.join("compatibility-games.json"),
            json!({GAME: {"play": {"windowed": true}}}),
        );
        assert_eq!(
            local_target_at(&roots, &g(GAME), (1920, 1080)).fullscreen,
            Some(false)
        );
    }

    #[test]
    fn existing_stored_values_read_back_unchanged() {
        let (_dir, roots) = roots();
        let files = fixtures(&roots);
        let before: Vec<Vec<u8>> = files.iter().map(|f| std::fs::read(f).unwrap()).collect();
        let downloads =
            json!({"parallelDownloads": 5, "pauseWhileGaming": false, "automaticUpdates": false});
        let device = Map::from_iter([("display.fps".to_string(), json!(90))]);
        let layers = read_layers(&roots, Some(&g(GAME)), true, Some(&downloads), &device);
        assert_eq!(
            resolved(&layers, "hosting.port"),
            (json!(50000), Source::Host)
        );
        assert_eq!(
            resolved(&layers, "hosting.name"),
            (json!("Den"), Source::Host)
        );
        assert_eq!(
            resolved(&layers, "downloads.parallel"),
            (json!(5), Source::Host)
        );
        assert_eq!(
            resolved(&layers, "compatibility.umu_executable"),
            (json!("/opt/umu/umu-run"), Source::Host)
        );
        assert_eq!(
            resolved(&layers, "compatibility.esync"),
            (json!(false), Source::Host),
            "retired keys stay readable"
        );
        assert_eq!(
            resolved(&layers, "compatibility.launch_arguments"),
            (json!(["-dx11"]), Source::Game)
        );
        assert_eq!(
            resolved(&layers, "compatibility.environment"),
            (json!("env-1"), Source::Game)
        );
        assert_eq!(
            resolved(&layers, "display.resolution"),
            (json!("2560x1440"), Source::GameOnDevice)
        );
        assert_eq!(
            resolved(&layers, "display.fps"),
            (json!(120), Source::GameOnDevice)
        );
        assert_eq!(
            resolved(&layers, "display.windowed"),
            (json!(false), Source::Default)
        );
        // A stored host-wide launch mode is ignored; the host routes as Automatic.
        assert_eq!(
            resolved(&layers, "steam.launch_mode"),
            (json!("auto"), Source::Default)
        );

        // Another device does not get this host's own per-game display values.
        let other = read_layers(&roots, Some(&g(GAME)), false, None, &device);
        assert_eq!(resolved(&other, "display.fps"), (json!(90), Source::Device));

        let steam = read_layers(&roots, Some(&g("steam:620")), true, None, &Map::new());
        assert_eq!(
            resolved(&steam, "steam.launch_mode"),
            (json!("hybrid"), Source::Game)
        );
        assert_eq!(
            resolved(&steam, "language"),
            (json!("german"), Source::Game)
        );

        let after: Vec<Vec<u8>> = files.iter().map(|f| std::fs::read(f).unwrap()).collect();
        assert_eq!(before, after, "reading writes nothing");
    }

    #[test]
    fn the_default_proton_reads_back_and_a_change_pins_games_that_already_ran() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, roots) = roots();
        let proton = dir.path().join("tools/GE-Proton9-9/proton");
        std::fs::create_dir_all(proton.parent().unwrap()).unwrap();
        std::fs::write(&proton, "fixture").unwrap();
        std::fs::set_permissions(&proton, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = proton.to_string_lossy().into_owned();
        put(
            &roots.config.join("compatibility.json"),
            json!({"customRunnerPaths": [path], "esync": false}),
        );
        let key = "compatibility.default_runtime";
        let layers = read_layers(&roots, None, true, None, &Map::new());
        // The fixture's file has no family: from before families, its latest was Automatic.
        let fresh = format!("latest:{}", mygs_runners::default_family().id);
        let automatic = format!("latest:{}", mygs_runners::automatic_family().id);
        assert_eq!(resolved(&layers, key).0, json!(automatic));
        let (def, value) = registry::check_write(key, Scope::Host, false, &json!(path)).unwrap();
        assert_eq!(location(&def.key, Scope::Host), Some(Loc::DefaultRuntime));
        // GAME ran on the fixture version (a managed record); OTHER never ran.
        const OTHER: &str = "b1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
        put(
            &roots.config.join("compatibility-games.json"),
            json!({GAME: {"proton": {"current": path, "worked": true}}, OTHER: {}}),
        );
        let pinned = set_default_runtime(&roots, &[GAME.into(), OTHER.into()], &value).unwrap();
        assert_eq!(pinned, [GAME]);
        let compat = read_json(&roots.config.join("compatibility.json")).unwrap();
        assert_eq!(compat["version"], json!(path));
        assert_eq!(compat["esync"], false, "untouched fields stay");
        // The game that ran keeps its version; the other follows the default.
        let games = read_json(&roots.config.join("compatibility-games.json")).unwrap();
        assert_eq!(games[GAME]["runtime"]["version"], json!(path));
        assert!(games[OTHER]["runtime"].is_null());
        let layers = read_layers(&roots, None, true, None, &Map::new());
        assert_eq!(resolved(&layers, key), (json!(path), Source::Host));
        // A version that is not an installed Proton is refused and nothing changes.
        assert!(set_default_runtime(&roots, &[], &json!("/nowhere/proton")).is_err());
        let compat = read_json(&roots.config.join("compatibility.json")).unwrap();
        assert_eq!(compat["version"], json!(path));
        // The newest of any family reads back with its family; an old client's plain
        // `latest` is Latest of the Automatic family, and a reset is the fresh default.
        for (value, read) in [
            (json!(fresh), fresh.clone()),
            (json!("latest"), automatic),
            (Value::Null, fresh.clone()),
        ] {
            set_default_runtime(&roots, &[], &value).unwrap();
            let layers = read_layers(&roots, None, true, None, &Map::new());
            assert_eq!(resolved(&layers, key).0, json!(read));
        }
        assert!(set_default_runtime(&roots, &[], &json!("latest:nowhere")).is_err());
    }

    #[test]
    fn current_display_can_override_a_fixed_device_resolution() {
        let (_dir, roots) = roots();
        fixtures(&roots);
        let key = "display.resolution";
        let loc = location(key, Scope::GameOnDevice).unwrap();
        let game = g(GAME);
        let device = json!({(key): "1920x1080"}).as_object().unwrap().clone();
        write_file(&roots, loc, Some(&game), &json!("current")).unwrap();
        let layers = read_layers(&roots, Some(&game), true, None, &device);
        assert_eq!(
            resolved(&layers, key),
            (json!("current"), Source::GameOnDevice)
        );
        write_file(&roots, loc, Some(&game), &Value::Null).unwrap();
        let layers = read_layers(&roots, Some(&game), true, None, &device);
        assert_eq!(resolved(&layers, key), (json!("1920x1080"), Source::Device));
        // Follow the game is a value of this game on this host too.
        write_file(&roots, loc, Some(&game), &json!("auto")).unwrap();
        let layers = read_layers(&roots, Some(&game), true, None, &device);
        assert_eq!(
            resolved(&layers, key),
            (json!("auto"), Source::GameOnDevice)
        );
    }

    #[test]
    fn writes_go_through_each_store_and_keep_other_fields() {
        let (_dir, roots) = roots();
        fixtures(&roots);
        let play = |key| location(key, Scope::GameOnDevice).unwrap();
        write_file(
            &roots,
            play("display.resolution"),
            Some(&g(GAME)),
            &json!("1920x1080"),
        )
        .unwrap();
        write_file(&roots, play("display.aspect"), Some(&g(GAME)), &Value::Null).unwrap();
        let games = read_json(&roots.config.join("compatibility-games.json")).unwrap();
        assert_eq!(
            games[GAME]["play"],
            json!({"width": 1920, "height": 1080, "fps": 120})
        );
        assert_eq!(games[GAME]["extraArgs"], json!(["-dx11"]));
        assert_eq!(games[GAME]["environmentId"], "env-1");

        let args = location("compatibility.launch_arguments", Scope::Game).unwrap();
        write_file(&roots, args, Some(&g(GAME)), &json!(["-vulkan"])).unwrap();
        for key in ["display.resolution", "display.fps"] {
            write_file(&roots, play(key), Some(&g(GAME)), &Value::Null).unwrap();
        }
        let games = read_json(&roots.config.join("compatibility-games.json")).unwrap();
        assert_eq!(games[GAME]["extraArgs"], json!(["-vulkan"]));
        assert!(
            games[GAME]["play"].is_null(),
            "an empty override is removed"
        );

        let umu = location("compatibility.umu_executable", Scope::Host).unwrap();
        write_file(&roots, umu, None, &json!("/usr/bin/umu-run")).unwrap();
        let compat = read_json(&roots.config.join("compatibility.json")).unwrap();
        assert_eq!(compat["umuExecutable"], "/usr/bin/umu-run");
        assert_eq!(compat["esync"], false, "untouched fields stay");

        let mode = location("steam.launch_mode", Scope::Game).unwrap();
        write_file(&roots, mode, Some(&g("steam:620")), &json!("standalone")).unwrap();
        let layers = read_layers(&roots, Some(&g("steam:620")), true, None, &Map::new());
        assert_eq!(
            resolved(&layers, "steam.launch_mode"),
            (json!("standalone"), Source::Game)
        );
        write_file(&roots, mode, Some(&g("steam:620")), &Value::Null).unwrap();
        let layers = read_layers(&roots, Some(&g("steam:620")), true, None, &Map::new());
        assert_eq!(
            resolved(&layers, "steam.launch_mode"),
            (json!("auto"), Source::Default)
        );

        // A value the store refuses leaves the file as it was.
        let before = std::fs::read(roots.config.join("compatibility-games.json")).unwrap();
        let env = location("compatibility.environment", Scope::Game).unwrap();
        assert!(write_file(&roots, env, Some(&g(GAME)), &json!("../escape")).is_err());
        assert_eq!(
            before,
            std::fs::read(roots.config.join("compatibility-games.json")).unwrap()
        );
        assert!(write_file(&roots, Loc::Locations, None, &json!("/games")).is_err());
    }

    #[test]
    fn realistic_host_files_resolve_every_value_they_hold() {
        // Copied from the shapes a P3 host writes (no secrets); Settings shows the host
        // values, the per-game ones resolve only for their game.
        let (_dir, roots) = roots();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/settings");
        for (name, to) in [
            (
                "streaming.ini",
                roots.profile.join(super::super::prefs::FILE),
            ),
            (
                "compatibility-games.json",
                roots.config.join("compatibility-games.json"),
            ),
        ] {
            std::fs::copy(fixtures.join(name), to).unwrap();
        }
        let game = "5f1c0d2e8a9b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d";
        let host = read_layers(&roots, None, true, None, &Map::new());
        for (key, value) in [
            ("hosting.name", json!("Living room")),
            ("hosting.capture_resolution", json!("1440p")),
            ("hosting.fps", json!(120)),
            ("hosting.bitrate", json!(40)),
            ("hosting.encoder", json!("nvenc")),
            ("hosting.fec", json!(true)),
        ] {
            assert_eq!(resolved(&host, key), (value, Source::Host), "{key}");
        }
        let per_game = read_layers(&roots, Some(&g(game)), true, None, &Map::new());
        assert_eq!(
            resolved(&per_game, "compatibility.launch_arguments"),
            (json!(["-dx11", "-skipintro"]), Source::Game)
        );
        assert_eq!(
            resolved(&per_game, "display.hide_cursor"),
            (json!(false), Source::GameOnDevice)
        );
        assert_eq!(
            resolved(&host, "display.hide_cursor"),
            (json!(true), Source::Default),
            "no game, no per-game value"
        );
        let other = read_layers(&roots, Some(&g("steam:620")), true, None, &Map::new());
        assert_eq!(
            resolved(&other, "display.resolution").1,
            Source::Default,
            "an empty play record is no override"
        );
    }

    #[test]
    fn a_steam_game_is_named_by_its_library_id() {
        let (_dir, roots) = roots();
        fixtures(&roots);
        let id = mygs_library::sha256_hex("steam:620");
        let library = [mygs_library::LibraryGame {
            id: id.clone(),
            source: "steam".into(),
            source_id: "620".into(),
            name: "Portal 2".into(),
            identity: None,
            ids: Vec::new(),
            installed: true,
            controllers: None,
            launch_ready: true,
            readiness_reason: String::new(),
        }];
        let game = GameRef::new(&id, &library);
        assert_eq!(game, g("steam:620"), "the older id names the same game");
        let layers = read_layers(&roots, Some(&game), true, None, &Map::new());
        assert_eq!(
            resolved(&layers, "language"),
            (json!("german"), Source::Game)
        );
        let mode = location("steam.launch_mode", Scope::Game).unwrap();
        write_file(&roots, mode, Some(&game), &json!("standalone")).unwrap();
        let args = location("compatibility.launch_arguments", Scope::Game).unwrap();
        write_file(&roots, args, Some(&game), &json!(["-novid"])).unwrap();
        let layers = read_layers(&roots, Some(&game), true, None, &Map::new());
        assert_eq!(
            resolved(&layers, "steam.launch_mode"),
            (json!("standalone"), Source::Game)
        );
        let games = read_json(&roots.config.join("compatibility-games.json")).unwrap();
        assert_eq!(games[&id]["extraArgs"], json!(["-novid"]));
        // A game the library does not know has no store values.
        let unknown = read_layers(&roots, Some(&g(GAME)), true, None, &Map::new());
        assert_ne!(resolved(&unknown, "language").1, Source::Game);
    }

    #[test]
    fn an_epic_game_language_reads_and_writes_its_epic_code() {
        let (_dir, roots) = roots();
        put(
            &roots.config.join("epic/settings.json"),
            json!({"Fixture": {"language": "pt-BR", "extra_args": ["kept"]}}),
        );
        let game = GameRef {
            id: mygs_library::sha256_hex("epicgames:Fixture"),
            source: "epicgames".into(),
            source_id: "Fixture".into(),
        };
        let layers = read_layers(&roots, Some(&game), true, None, &Map::new());
        assert_eq!(
            resolved(&layers, "language"),
            (json!("brazilian"), Source::Game)
        );
        assert_eq!(epic_language(&json!("french")).unwrap(), json!("fr"));
        assert!(epic_language(&Value::Null).unwrap().is_null());
        assert!(epic_language(&json!("klingon")).is_err());
    }

    /// The game panel's automatic updates and channel are the game's own values in
    /// `compatibility-games.json`; the host's switch stays in the download scheduler.
    #[test]
    fn a_game_refuses_its_own_latest() {
        let (_dir, roots) = roots();
        let loc = location("compatibility.runtime", Scope::Game).unwrap();
        let family = &mygs_runners::default_family().id;
        let latest = json!({"defaultRunner":"proton","family":family,"version":"latest"});
        assert!(write_file(&roots, loc, Some(&g(GAME)), &latest).is_err());
        let file = roots.config.join("compatibility-games.json");
        assert!(read_json(&file).is_none_or(|games| games[GAME]["runtime"].is_null()));
    }

    #[test]
    fn a_shared_environment_game_refuses_its_own_runtime() {
        let (_dir, roots) = roots();
        let environment = location("compatibility.environment", Scope::Game).unwrap();
        write_file(
            &roots,
            environment,
            Some(&g(GAME)),
            &json!("ext-ubisoft-connect"),
        )
        .unwrap();
        let file = roots.config.join("compatibility-games.json");
        let before = std::fs::read(&file).unwrap();
        let write = prepare_write(
            "compatibility.runtime",
            Scope::Game,
            true,
            &json!("latest:ge-proton"),
        )
        .unwrap();
        let error = write_file(&roots, write.loc, Some(&g(GAME)), &write.stored).unwrap_err();
        assert_eq!(format!("{error:#}"), codes::INVALID_REQUEST);
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn the_runtime_row_is_not_resolved_for_a_shared_environment() {
        let values = |environment: &str| {
            let mut values = Map::new();
            values.insert(
                "compatibility.environment".into(),
                json!({"value": environment}),
            );
            values.insert("compatibility.runtime".into(), json!({"value": null}));
            drop_shared_runtime(&mut values);
            values
        };
        assert!(!values("ext-ubisoft-connect").contains_key("compatibility.runtime"));
        assert!(values("steam-account-1-230410").contains_key("compatibility.runtime"));
    }

    #[test]
    fn a_game_scope_write_lands_in_the_game_file_not_the_host_file() {
        let (_dir, roots) = roots();
        let key = "downloads.automatic_updates";
        assert_eq!(
            location(key, Scope::Host),
            Some(Loc::Downloads("automaticUpdates"))
        );
        let game = location(key, Scope::Game).unwrap();
        write_file(&roots, game, Some(&g(GAME)), &json!(false)).unwrap();
        let channel = location("game.channel", Scope::Game).unwrap();
        write_file(&roots, channel, Some(&g(GAME)), &json!("nightly")).unwrap();
        let games = read_json(&roots.config.join("compatibility-games.json")).unwrap();
        assert_eq!(games[GAME]["automaticUpdates"], false);
        assert_eq!(games[GAME]["channel"], "nightly");
        assert!(!roots.config.join("downloads").exists());
        // The game's value beats the host's; null gives the host's back.
        let host = json!({"automaticUpdates": true});
        let layers = read_layers(&roots, Some(&g(GAME)), true, Some(&host), &Map::new());
        assert_eq!(resolved(&layers, key), (json!(false), Source::Game));
        assert_eq!(
            resolved(&layers, "game.channel"),
            (json!("nightly"), Source::Game)
        );
        write_file(&roots, game, Some(&g(GAME)), &Value::Null).unwrap();
        let layers = read_layers(&roots, Some(&g(GAME)), true, Some(&host), &Map::new());
        assert_eq!(resolved(&layers, key), (json!(true), Source::Host));
    }

    /// Choosing a shared environment only records it; the game's progress is not moved.
    #[test]
    fn choosing_a_shared_environment_moves_nothing() {
        use mygs_runners::{EnvironmentStore, WindowsArch};
        const SAVE: &str = "drive_c/users/steamuser/Documents/game/1.save";
        let (_dir, roots) = roots();
        let store = EnvironmentStore::new(
            roots.config.clone(),
            mygs_library::layout::data(&roots.data),
        );
        let (old, new) = ("steam-account-1-230410", "ext-test-main");
        let old_prefix = store.create(old, WindowsArch::Win64).unwrap().prefix;
        let new_prefix = store.ensure_shared(new, "test").unwrap().profile.prefix;
        std::fs::create_dir_all(old_prefix.join(SAVE).parent().unwrap()).unwrap();
        std::fs::write(old_prefix.join(SAVE), b"progress").unwrap();
        let env = location("compatibility.environment", Scope::Game).unwrap();
        write_file(&roots, env, Some(&g(GAME)), &json!(old)).unwrap();
        write_file(&roots, env, Some(&g(GAME)), &json!(new)).unwrap();
        assert_eq!(
            mygs_runners::game_settings(&roots.config, GAME)
                .unwrap()
                .environment_id
                .as_deref(),
            Some(new)
        );
        assert!(!new_prefix.join(SAVE).exists());
        assert_eq!(std::fs::read(old_prefix.join(SAVE)).unwrap(), b"progress");
    }

    #[test]
    fn changes_are_numbered_and_bounded() {
        let events = SettingsEvents::default();
        assert_eq!(events.since(0)["complete"], true);
        for n in 0..70 {
            events.publish(json!({"key": "hosting.port", "value": n}));
        }
        let all = events.since(0);
        assert_eq!(all["revision"], 70);
        assert_eq!(all["complete"], false, "the first six were dropped");
        assert_eq!(all["changes"].as_array().unwrap().len(), RECENT);
        let recent = events.since(68);
        assert_eq!(recent["complete"], true);
        assert_eq!(recent["changes"][0]["revision"], 69);
        assert_eq!(recent["changes"][1]["value"], 69);
    }
}
