//! MIT desktop integration with the owned native MyGS host.
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use mss_transport::feature::{FeatureReplyHeader, FeatureRequest, FeatureResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

mod art_cache;
mod control;
pub mod controller_join;
mod game_values;
mod games_cache;
mod group;
mod host_ops;
mod links;
mod management;
mod page_ops;
pub mod play;
mod processes;
mod remote;
mod shortcut;
mod stores;
#[cfg(test)]
pub(crate) mod tests;

pub use control::*;
use game_values::*;
pub use host_ops::*;
pub(crate) use management::*;
pub use processes::*;
pub(crate) use shortcut::quote;
pub use shortcut::repoint_entries;
mod wake;
use remote::*;
pub use stores::*;

/// What older builds kept of another device of the group in `desktop.json`: its library from
/// the last answer, keyed by device id. Wake addresses live in the host's reach hints.
#[derive(Clone, Serialize, Deserialize)]
struct Store {
    #[serde(default = "default_settings")]
    settings: Value,
}
/// The registry's desktop default of one setting: the one source of defaults.
pub(super) fn registry_default(key: &str) -> Value {
    mygs_library::settings_registry::find(key)
        .expect("registered setting")
        .default_for("desktop")
        .clone()
}
fn default_settings() -> Value {
    let d = registry_default;
    let mut settings = json!({
        "sounds": d("appearance.sounds"),
        "soundVolume": d("appearance.sound_volume"),
        "updateCheck": d("app.update_check"), "updateChannel": d("app.update_channel"),
        "receiver": {
            // Resolution `current` is stored as no size; the bitrate is stored in kbps.
            "width": null, "height": null, "fps": d("display.fps"),
            "bitrateKbps": d("streaming.bitrate").as_u64().unwrap_or(0) * 1000,
            "videoCodec": d("streaming.video_codec"), "audioCodec": d("streaming.audio_codec"),
            "audioChannels": d("streaming.audio_channels"),
            "latency": d("streaming.latency"),
            "fec": d("streaming.fec"),
            "statsOverlay": d("streaming.stats_overlay"),
            "chroma": d("streaming.chroma"),
            "wifiGuard": d("streaming.wifi_guard"),
            "zeroCopy": d("streaming.zero_copy"),
            "vsync": d("streaming.vsync"), "adaptiveSync": d("streaming.vrr"),
            "controller": d("input.controller"),
            "windowed": d("display.windowed"), "aspect": d("display.aspect"),
            "hideCursor": d("display.hide_cursor"), "hdr": d("display.hdr"),
            "showHost": d("streaming.show_on_host"), "hostAudio": d("streaming.host_audio"),
            "swapFaceButtons": d("input.swap_face_buttons")
        }
    });
    // Outside the literal above, which is at `json!`'s recursion limit.
    for (field, key) in [
        ("monitor", "streaming.monitor"),
        ("systemKeys", "streaming.capture_system_keys"),
        ("quitShortcut", "streaming.quit_shortcut"),
        ("releaseShortcut", "streaming.release_shortcut"),
        ("padLeave", "streaming.pad_leave"),
        ("padStats", "streaming.pad_stats"),
        ("muteUnfocused", "streaming.mute_unfocused"),
        ("microphone", "streaming.microphone"),
        ("swapMouseButtons", "streaming.swap_mouse_buttons"),
        ("reverseScroll", "streaming.reverse_scroll"),
        ("streamAudio", "streaming.audio"),
        ("audioFrame", "streaming.audio_frame"),
        ("maxBitrateMbps", "streaming.max_bitrate"),
    ] {
        settings["receiver"][field] = d(key);
    }
    // Beside the literal: one more key there passes `json!`'s recursion limit.
    settings["language"] = d("app.language");
    settings
}
/// Complete and validate persisted/imported device settings before they become live.
pub(crate) fn normalized_settings(settings: Value) -> Result<Value> {
    let mut provided = settings
        .as_object()
        .context("Settings must be an object")?
        .clone();
    let mut defaults = default_settings();
    let target = defaults.as_object_mut().unwrap();
    if let Some(receiver) = provided.remove("receiver") {
        let supplied = receiver
            .as_object()
            .context("Receiver settings must be an object")?;
        let current = target.get_mut("receiver").unwrap().as_object_mut().unwrap();
        for (key, value) in supplied {
            current.insert(key.clone(), value.clone());
        }
    }
    for (key, value) in provided {
        target.insert(key, value);
    }
    if let Some(fec) = mygs_library::settings_registry::find("streaming.fec")
        .and_then(|definition| definition.check(&defaults["receiver"]["fec"]))
    {
        defaults["receiver"]["fec"] = fec;
    }
    receiver_args("127.0.0.1:1", "validate", false, &defaults["receiver"])?;
    Ok(defaults)
}
#[derive(Default)]
struct ReceiverReport {
    refusal: Option<TypedError>,
    phase: String,
    /// The host's last progress frame; a v2 one names `stage`, `stages` and `note`.
    launch: Value,
    error: Option<String>,
    stderr: String,
    exit_code: Option<i32>,
    service_notice: Option<String>,
    /// The receiver's last `MyGS picture: <code>` line: how HDR stands for this stream.
    picture: Option<String>,
    /// The receiver's `MyGS codec: <codec>` line: the video codec in use (what Auto became).
    codec: Option<String>,
    /// The receiver's `MyGS stream summary: <text>` line when a stream ended.
    summary: Option<String>,
    /// The stage a failed start stopped at (`MyGS connect failed: <id>`).
    failed_stage: Option<mss_transport::ConnectStage>,
    /// Why the receiver ended the stream itself (`MyGS end reason: <id>`).
    end_reason: Option<mss_transport::CloseReason>,
    /// The receiver's last `MyGS resolution: <json>` line (`resolution-follow-v1`): the mode,
    /// the size the game renders and the size streamed, for the overlay's Resolution row.
    resolution: Option<Value>,
    /// The receiver's last `MyGS role: <role>` line (`join-v1`): `joined` beside the lead,
    /// or `lead` (a joined screen that was promoted).
    role: Option<String>,
}
struct State {
    store: Store,
    backend: Option<Child>,
    receiver: Option<Child>,
    receiver_report: Arc<Mutex<ReceiverReport>>,
    /// In-stream Stats overlay toggles saved so far; the desktop applies a poll once per count.
    stats_overlay_events: u64,
}
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static FEATURES: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
static OPERATIONS: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
pub(crate) static EPIC_HELPER: OnceLock<PathBuf> = OnceLock::new();

pub fn configure_epic_helper(path: PathBuf) {
    let _ = EPIC_HELPER.set(path);
}
pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}
pub(crate) fn config() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
}
/// Where a start's time goes: the first eight bootstrap and library reads of an app run.
fn start_timing(what: &str, started: std::time::Instant) {
    static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
        mygs_library::log::line(
            "start",
            &format!("{what} ms={}", started.elapsed().as_millis()),
        );
    }
}
fn root() -> PathBuf {
    config().join(mygs_library::layout::DESKTOP_CONFIG)
}
fn state() -> Result<&'static Mutex<State>> {
    if let Some(s) = STATE.get() {
        return Ok(s);
    }
    let store = read_store()?;
    let _ = STATE.set(Mutex::new(State {
        store,
        backend: None,
        receiver: None,
        receiver_report: Arc::new(Mutex::new(ReceiverReport::default())),
        stats_overlay_events: 0,
    }));
    Ok(STATE.get().unwrap())
}
/// The settings as saved now. The tray process keeps its own copy of the store from its start,
/// so its live overlay reads the app's latest values from disk.
pub fn saved_settings() -> Result<Value> {
    Ok(read_store()?.settings)
}
fn read_store() -> Result<Store> {
    let path = root().join("desktop.json");
    let mut store = if path.exists() {
        // No size limit: the settings must load.
        serde_json::from_slice(&private_read(&path, u64::MAX)?)?
    } else {
        Store {
            settings: default_settings(),
        }
    };
    store.settings = normalized_settings(store.settings)?;
    Ok(store)
}
fn lock() -> Result<std::sync::MutexGuard<'static, State>> {
    state()?
        .lock()
        .map_err(|_| anyhow::anyhow!("desktop state unavailable"))
}
fn private_read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(path.is_absolute(), "path must be absolute");
    let mut part = PathBuf::new();
    for c in path.components() {
        ensure!(
            !matches!(c, std::path::Component::ParentDir),
            "path traversal is forbidden"
        );
        part.push(c);
        ensure!(
            !std::fs::symlink_metadata(&part)?.file_type().is_symlink(),
            "symlink paths are forbidden"
        );
    }
    let m = std::fs::metadata(path)?;
    ensure!(
        m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0
            && m.len() <= limit,
        "{} must be an owner-only regular file within the size limit; run `chmod 600 {}`",
        path.display(),
        path.display()
    );
    Ok(std::fs::read(path)?)
}
fn save(store: &Store) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(store)?;
    write_private(&root(), "desktop.json", &bytes, true)
}
const UPDATE: &str = "update.json";
/// The app's last good release check, beside `desktop.json`. Only a cache.
pub(crate) fn read_kept_update() -> Result<Value> {
    Ok(serde_json::from_slice(&private_read(
        &root().join(UPDATE),
        4096,
    )?)?)
}
pub(crate) fn keep_update(check: &Value) -> Result<()> {
    write_private(&root(), UPDATE, check.to_string().as_bytes(), false)
}
/// Replaces `dir/name` in one step, 0600 in a 0700 folder. `durable` also waits for the disk,
/// which a cache does not need.
fn write_private(dir: &Path, name: &str, bytes: &[u8], durable: bool) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    ensure!(
        !std::fs::symlink_metadata(dir)?.file_type().is_symlink(),
        "unsafe settings directory"
    );
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    if durable {
        file.as_file().sync_all()?;
    }
    file.persist(dir.join(name))?;
    if durable {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
        .with_context(|| format!("missing or invalid {key}"))
}
/// `local` (this device's own host) or the device id of another member of the group.
fn host(v: &Value) -> &str {
    v["hostId"].as_str().unwrap_or("local")
}
/// The games a device's library listed: `games`, `entries` or a bare list, each tagged
/// with its device and whether it answered now.
fn normalize_games(raw: &Value, id: &str, online: bool) -> Vec<Value> {
    let games = raw
        .as_array()
        .or_else(|| raw["games"].as_array())
        .or_else(|| raw["entries"].as_array());
    games
        .into_iter()
        .flatten()
        .filter_map(|g| {
            let mut g = g.clone();
            let o = g.as_object_mut()?;
            if !o.get("id")?.is_string() {
                return None;
            }
            let title = o
                .get("title")
                .or(o.get("name"))
                .cloned()
                .unwrap_or(json!("Untitled"));
            o.insert("title".into(), title);
            o.entry("source").or_insert(json!("unknown"));
            o.insert("hostId".into(), json!(id));
            o.insert("online".into(), json!(online));
            Some(g)
        })
        .collect()
}
fn export_private_limited(path: &Path, bytes: &[u8], limit: usize) -> Result<()> {
    use std::io::Write;
    ensure!(
        path.is_absolute() && path.as_os_str().len() <= 4096,
        "export path must be absolute and bounded"
    );
    ensure!(bytes.len() <= limit, "export exceeds its size limit");
    let parent = path.parent().context("export parent missing")?;
    let mut current = PathBuf::new();
    for part in parent.components() {
        ensure!(
            !matches!(part, std::path::Component::ParentDir),
            "export path traversal"
        );
        current.push(part);
        ensure!(
            !std::fs::symlink_metadata(&current)?
                .file_type()
                .is_symlink(),
            "export parent symlink"
        );
    }
    let metadata = std::fs::metadata(parent)?;
    ensure!(
        metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o022 == 0,
        "export directory must belong to this user and not be writable by others"
    );
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    Ok(())
}
fn normalize_status(mut value: Value) -> Value {
    if value.get("local_game_running").is_some() {
        let local = value["local_game_running"] == true;
        let active = local || value["stream_game_running"] == true;
        value["running"] = if local {
            value["local_game_id"].clone()
        } else {
            value["native"]["running"].clone()
        };
        value["runningTitle"] = if local {
            value["local_game_title"].clone()
        } else {
            Value::Null
        };
        value["session_id"] = value["native"]["session_id"].clone();
        value["busy"] = json!(active);
    }
    value
}
fn executable(program: &str) -> Result<PathBuf> {
    if program == mygs_library::programs::CLIENT
        && let Some(path) = std::env::var_os("MYGS_CLIENT_BINARY")
    {
        let path = PathBuf::from(path);
        ensure!(
            path.is_absolute() && path.is_file(),
            "MYGS_CLIENT_BINARY must name an existing absolute binary path"
        );
        return Ok(path);
    }
    let app_dir = std::env::current_exe()?;
    let app_dir = app_dir.parent().unwrap_or(Path::new("/"));
    let candidates = [
        app_dir.to_path_buf(),
        // A package keeps the host programs in `libexec/` beside the app.
        app_dir.join("libexec"),
        home().join(".local/opt/mygs/libexec"),
    ];
    candidates
        .into_iter()
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
        .with_context(|| format!("installed {program} was not found"))
}

/// An emulator ID as the host names it.
fn extension_id(p: &Value) -> Result<&str> {
    valid_extension_id(text(p, "id")?)
}
fn valid_extension_id(id: &str) -> Result<&str> {
    ensure!(
        id.len() <= 32
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "invalid emulator ID"
    );
    Ok(id)
}
fn token<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    let v = text(p, key)?;
    ensure!(
        v.len() <= 128
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b)),
        "invalid {key}"
    );
    Ok(v)
}
/// A release tag or version as GitHub and the host name it: printable, no spaces, never an option.
fn release_word<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    let v = text(p, key)?;
    ensure!(
        v.len() <= 128 && !v.starts_with('-') && v.bytes().all(|b| b.is_ascii_graphic()),
        "invalid {key}"
    );
    Ok(v)
}
/// A release channel id as an emulator's manifest declares it (`[a-z0-9-]`, 1 to 32); the
/// host checks that the emulator has it.
fn release_channel(p: &Value) -> Result<&str> {
    let channel = text(p, "channel")?;
    ensure!(
        channel.len() <= 32
            && channel
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "unknown channel"
    );
    Ok(channel)
}
/// The optional launch variant of a game launch.
fn launch_action(p: &Value) -> Result<Option<String>> {
    let action = match p.get("launchAction") {
        None | Some(Value::Null) => None,
        Some(_) => Some(token(p, "launchAction")?.to_owned()),
    };
    match p.get("steamBackend") {
        None | Some(Value::Null) => Ok(action),
        Some(Value::String(backend)) if backend == "standalone" => {
            ensure!(
                action.as_deref().is_none_or(|a| matches!(
                    a,
                    "cloud-local" | "cloud-retry" | "cloud-use-local" | "cloud-use-remote"
                )),
                "Standalone cannot be combined with this launch action"
            );
            Ok(Some(action.map_or_else(
                || "standalone".into(),
                |action| format!("standalone-{action}"),
            )))
        }
        // The route fallback's "Play through Steam": the official client for one launch.
        Some(Value::String(backend)) if backend == "hybrid" => {
            ensure!(
                action.is_none(),
                "Steam cannot be combined with this launch action"
            );
            Ok(Some("steam-client".into()))
        }
        _ => bail!("Invalid one-launch Steam mode"),
    }
}
/// A local `extensions.icon` reply as a data URL; only the two icon types, bounded.
fn icon_data_url(reply: &Value) -> Result<Value> {
    let kind = reply["content_type"].as_str().unwrap_or_default();
    ensure!(
        matches!(kind, "image/png" | "image/svg+xml"),
        "unsupported icon type"
    );
    let data = reply["data"].as_str().context("icon data missing")?;
    ensure!(
        data.len() <= 400 * 1024
            && base64::engine::general_purpose::STANDARD
                .decode(data)
                .is_ok(),
        "invalid icon data"
    );
    Ok(json!({"dataUrl": format!("data:{kind};base64,{data}")}))
}
/// The page a `page.*` op names: a game or an extension, exactly one, as (key, id, paired route base).
fn page_target(p: &Value) -> Result<(&'static str, &str, String)> {
    let set = |k: &str| p.get(k).is_some();
    match (set("game"), set("extension"), set("store")) {
        (true, false, false) => {
            let id = token(p, "game")?;
            Ok(("game", id, format!("/mygs/v1/games/{id}")))
        }
        (false, true, false) => {
            let id = valid_extension_id(text(p, "extension")?)?;
            Ok(("extension", id, format!("/mygs/v1/extensions/{id}")))
        }
        (false, false, true) => Ok(("store", stores::store_id(p)?, String::new())),
        _ => bail!("name exactly one game, extension or store"),
    }
}
/// The paired-route request for a page on a host.
fn remote_page_request(op: &str, p: &Value) -> Result<Value> {
    let (target, _, path) = page_target(p)?;
    ensure!(
        target != "store",
        "Store pages are managed on this device only"
    );
    let post = |route: &str| -> Result<Value> {
        let item = text(p, "item")?;
        let request = FeatureRequest {
            request_id: 1,
            method: "POST".into(),
            path: format!("{path}/{route}/{item}"),
            body: None,
            if_none_match: None,
        };
        request.validate()?;
        Ok(json!({"hostId": host(p), "method": request.method, "path": request.path}))
    };
    match op {
        "page.get" => {
            Ok(json!({"hostId": host(p), "method": "GET", "path": format!("{path}/page")}))
        }
        "page.set" => {
            ensure!(p["values"].is_object(), "values must be an object");
            Ok(
                json!({"hostId": host(p), "method": "PUT", "path": format!("{path}/values"),
                "body": {"section": text(p, "section")?, "revision": text(p, "revision")?, "values": p["values"]}}),
            )
        }
        "page.run" if target == "game" => post("actions"),
        "page.job" => {
            ensure!(target == "game", "start a job for a paired game");
            post("jobs")
        }
        "page.run" => bail!("only game actions can run on a paired host"),
        _ => bail!("unknown page operation"),
    }
}
pub async fn dispatch(operation: String, payload: Value) -> std::result::Result<Value, String> {
    dispatch_typed(operation, payload).await.map_err(|error| {
        error["message"]
            .as_str()
            .or(error.as_str())
            .unwrap_or_default()
            .to_owned()
    })
}
/// Serialize state mutations and process lifetime operations, but do not block independent reads.
fn mutation(operation: &str) -> bool {
    matches!(
        operation,
        "bootstrap"
            | "store.sign-out"
            | "store.import"
            | "compatibility.environment.reset"
            | "steam.native-saves.apply"
            | "local.installer.begin"
            | "local.installer.finish"
            | "local.add"
            | "local.update"
            | "identity.set"
            | "identity.edit"
            | "settings.save"
            | "receiver.start"
            | "receiver.continue_here"
            | "receiver.disconnect"
            | "backend.start"
            | "backend.stop"
            | "host.exit"
            | "shutdown"
    )
}
/// `dispatch` with the desktop's error value (`error_value`): typed failures keep their code.
pub async fn dispatch_typed(
    operation: String,
    payload: Value,
) -> std::result::Result<Value, Value> {
    let mutation = mutation(&operation);
    let _guard = if mutation {
        Some(
            OPERATIONS
                .get_or_init(|| tokio::sync::Mutex::new(()))
                .lock()
                .await,
        )
    } else {
        None
    };
    dispatch_inner(&operation, payload)
        .await
        .map_err(|e| error_value(&e))
}
async fn receiver_options(p: &Value) -> Result<Value> {
    let mut options = lock()?.store.settings["receiver"].clone();
    if let Some(overrides) = p["options"].as_object() {
        for (k, v) in overrides {
            options[k] = v.clone()
        }
    }
    if asks_current_display(&options) {
        let monitor = serde_json::from_value(p["currentDisplay"].clone()).ok();
        let screen = options["monitor"]
            .as_str()
            .filter(|screen| *screen != "auto");
        let mode = desktop_mode(monitor, screen).await;
        apply_current_display(&mut options, mode);
    }
    Ok(options)
}

async fn dispatch_inner(op: &str, p: Value) -> Result<Value> {
    match op {
        "session.settings.apply" => control::apply_live_settings(&p).await,
        "host.preparation.recover" => management_operation(op, &p).await,
        op if op.starts_with("store.") => store_dispatch(op, &p).await,
        "stores.available" => added_stores_dispatch(op, &p).await,
        // A step of a game's setup plan, on this device's host only.
        "setup.step" => {
            ensure!(host(&p) == "local", "Set up games on their own device");
            forward(op, &p).await
        }
        op if op.starts_with("steam.") => steam_dispatch(op, &p).await,
        op if op.starts_with("local.") || op.starts_with("identity.") => {
            crate::local_management::dispatch(op, &p).await
        }
        op if op.starts_with("locations.") => storage_dispatch(op, &p).await,
        op if op.starts_with("downloads.") => downloads_dispatch(op, &p).await,
        op if op.starts_with("jobs.") => jobs_dispatch(op, &p).await,
        op if op.starts_with("compatibility.") => compatibility_dispatch(op, &p).await,
        "launch.check" | "launch.check.discard" => {
            // Early checks are local reads on this device's host.
            if host(&p) != "local" {
                return Ok(
                    json!({"ready":false,"route":null,"stages":[],"blockers":[],"update":false}),
                );
            }
            control_within(
                json!({"gameId": token(&p, "gameId")?}),
                op,
                Duration::from_secs(10),
            )
            .await
        }
        "bootstrap" => {
            let started = std::time::Instant::now();
            let available = control(json!({}), "status").await.is_ok();
            let profiles = group::members().await;
            let active = receiver_active();
            start_timing("bootstrap", started);
            let s = lock()?;
            Ok(
                json!({"profiles":profiles,"settings":s.store.settings,"receiver":{"running":active},"localAvailable":available,"gameOverrides":mygs_runners::all_game_settings(&mygs_runners::CompatibilityConfig::root_from_home()?)?}),
            )
        }
        "receiver.status" => receiver_snapshot(),
        "profiles.wake" => Ok(json!({"online": wake::wake(text(&p, "id")?).await?})),
        op if group::ACTIONS.contains(&op) => {
            let reply = group::forward(op, p).await?;
            if op == "group.status" {
                games_cache::keep_members(&reply);
            }
            Ok(reply)
        }
        "settings.get" => Ok(lock()?.store.settings.clone()),
        "settings.save" => {
            let fields = p["settings"]
                .as_object()
                .context("settings must be an object")?;
            ensure!(
                serde_json::to_vec(fields)?.len() <= 65536,
                "settings too large"
            );
            let mut s = lock()?;
            let mut next = s.store.clone();
            let target = next.settings.as_object_mut().context("invalid settings")?;
            for (k, v) in fields {
                target.insert(k.clone(), v.clone());
            }
            ensure!(
                next.settings["receiver"].is_object(),
                "receiver settings must be an object"
            );
            receiver_args("127.0.0.1:1", "validate", false, &next.settings["receiver"])?;
            save(&next)?;
            s.store = next;
            Ok(s.store.settings.clone())
        }
        "configuration.export" => {
            page_ops::export_configuration(text(&p, "id")?, Path::new(text(&p, "path")?)).await
        }
        "configuration.import" => {
            page_ops::import_configuration(text(&p, "id")?, Path::new(text(&p, "path")?)).await
        }
        "extensions.list" => extensions_list(&p).await,
        "extensions.inspect" => {
            ensure!(
                host(&p) == "local",
                "emulators are added on this device only"
            );
            // One release of an installed extension, or an address.
            let mut request = if p.get("id").is_some_and(|v| !v.is_null()) {
                json!({"id": extension_id(&p)?})
            } else {
                json!({"url": text(&p, "url")?})
            };
            pass_on(
                &p,
                &mut request,
                &[("tag", "tag"), ("testReleases", "test_releases")],
            );
            control_within(request, "extensions.inspect", EXTENSION_INSTALL).await
        }
        "extensions.install" => {
            ensure!(
                host(&p) == "local",
                "emulators are added on this device only"
            );
            ensure!(
                p["confirmRunsAsUser"] == true,
                "confirm that the emulator's code runs as your user"
            );
            let mut request = json!({"url": text(&p, "url")?, "confirm_runs_as_user": true});
            if p["repair"] == true {
                request["repair"] = json!(true);
            }
            pass_on(
                &p,
                &mut request,
                &[("accept_file", "accept_file"), ("agreed", "agreed")],
            );
            if let Some(store) = p.get("store").filter(|v| !v.is_null()) {
                ensure!(
                    store["source"].is_string() && store["repository"].is_string(),
                    "invalid store entry"
                );
                request["store"] =
                    json!({"source": store["source"], "repository": store["repository"]});
            }
            control_within(request, "extensions.install", EXTENSION_INSTALL).await
        }
        "extensions.sources.list"
        | "extensions.sources.add"
        | "extensions.sources.accept"
        | "extensions.sources.enable"
        | "extensions.sources.remove"
        | "extensions.sources.refresh"
        | "extensions.store.list"
        | "extensions.store.choose"
        | "extensions.store.inspect"
        | "extensions.store.image"
        | "extensions.store.about" => host_ops::extension_store(op, &p).await,
        "extensions.install_local" => {
            ensure!(
                host(&p) == "local",
                "extensions are added on this device only"
            );
            ensure!(
                p["confirmRunsAsUser"] == true,
                "confirm that the extension's code runs as your user"
            );
            control_within(
                json!({"path": text(&p, "path")?, "confirm_runs_as_user": true}),
                "extensions.install_local",
                EXTENSION_INSTALL,
            )
            .await
        }
        "extensions.remove" => {
            ensure!(
                host(&p) == "local",
                "emulators are removed from this device only"
            );
            let mut request = json!({"id": extension_id(&p)?});
            if p["deleteData"] == true {
                request["delete_data"] = json!(true);
            }
            control(request, "extensions.remove").await
        }
        "extensions.check_updates" => {
            ensure!(
                host(&p) == "local",
                "updates are checked on this device only"
            );
            let mut request = json!({});
            if p.get("id").is_some_and(|v| !v.is_null()) {
                request["id"] = json!(extension_id(&p)?);
            }
            control_within(request, "extensions.check_updates", EXTENSION_CHECK).await
        }
        "extensions.rollback" => {
            ensure!(
                host(&p) == "local",
                "emulators are rolled back on this device only"
            );
            control_within(
                json!({"id": extension_id(&p)?}),
                "extensions.rollback",
                EXTENSION_CHECK,
            )
            .await
        }
        "extensions.set_enabled" => {
            ensure!(
                host(&p) == "local",
                "emulators are enabled on this device only"
            );
            ensure!(p["enabled"].is_boolean(), "enabled must be boolean");
            control(
                json!({"id": extension_id(&p)?, "enabled": p["enabled"]}),
                "extensions.set_enabled",
            )
            .await
        }
        "extensions.releases" => {
            ensure!(host(&p) == "local", "releases are read on this device only");
            let mut request = json!({"id": extension_id(&p)?});
            if p["refresh"] == true {
                request["refresh"] = json!(true);
            }
            control_within(request, "extensions.releases", EXTENSION_CHECK).await
        }
        "extensions.set_channel" => {
            ensure!(
                host(&p) == "local",
                "channels are chosen on this device only"
            );
            control_within(
                json!({"id": extension_id(&p)?, "channel": release_channel(&p)?}),
                "extensions.set_channel",
                EXTENSION_CHECK,
            )
            .await
        }
        "extensions.skip_update" => {
            ensure!(
                host(&p) == "local",
                "updates are skipped on this device only"
            );
            control(
                json!({"id": extension_id(&p)?, "version": release_word(&p, "version")?}),
                "extensions.skip_update",
            )
            .await
        }
        "extensions.install_release" => {
            ensure!(
                host(&p) == "local",
                "emulators are installed on this device only"
            );
            ensure!(
                p["confirmRunsAsUser"] == true,
                "confirm that the emulator's code runs as your user"
            );
            let mut request =
                json!({"tag": release_word(&p, "tag")?, "confirm_runs_as_user": true});
            if p.get("id").is_some_and(|v| !v.is_null()) {
                request["id"] = json!(extension_id(&p)?);
            } else {
                request["url"] = json!(text(&p, "url")?);
            }
            // The channel a first install follows (the add dialog's choice).
            if p.get("channel").is_some_and(|v| !v.is_null()) {
                request["channel"] = json!(release_channel(&p)?);
            }
            pass_on(&p, &mut request, &[("agreed", "agreed")]);
            control_within(request, "extensions.install_release", EXTENSION_CHECK).await
        }
        "extensions.icon" => {
            let (id, key) = (extension_id(&p)?, token(&p, "key")?);
            if host(&p) == "local" {
                icon_data_url(&control(json!({"id": id, "key": key}), "extensions.icon").await?)
            } else {
                feature(&json!({"hostId": host(&p), "method": "GET", "path": format!("/mygs/v1/extensions/{id}/icon/{key}")})).await
            }
        }
        "page.get" | "page.set" | "page.run" | "page.job" => {
            if host(&p) != "local" {
                return feature(&remote_page_request(op, &p)?).await;
            }
            let (key, id, _) = page_target(&p)?;
            let mut request = json!({ key: id });
            if op != "page.get" {
                if matches!(op, "page.run" | "page.job") {
                    let item = text(&p, "item")?;
                    if op == "page.run"
                        && let Some(reply) = stores::desktop_page_run(key, id, item).await?
                    {
                        return Ok(reply);
                    }
                    request["item"] = json!(item);
                } else {
                    ensure!(p["values"].is_object(), "values must be an object");
                    request["section"] = json!(text(&p, "section")?);
                    request["revision"] = json!(text(&p, "revision")?);
                    request["values"] = p["values"].clone();
                }
            }
            control(request, op).await
        }
        // An extension game's inputs, builds and updates: the owner's own host only.
        "game.input.set" | "game.build" | "game.update" | "game.saves.check"
        | "game.saves.bring" => {
            ensure!(host(&p) == "local", "Change a game's files on its host");
            let mut request = json!({"game": token(&p, "game")?});
            if op == "game.build" {
                request["action"] = json!(text(&p, "action")?);
            } else if op == "game.input.set" {
                request["input"] = json!(text(&p, "input")?);
                request["path"] = json!(text(&p, "path")?);
            }
            if op.starts_with("game.saves.") {
                request["path"] = json!(text(&p, "path")?);
                if op == "game.saves.bring" {
                    request["token"] = json!(text(&p, "token")?);
                }
            }
            control(request, op).await
        }
        // The host owns notifications; the app asks its own host through control.sock.
        "notifications.list"
        | "notifications.pending"
        | "notifications.presented"
        | "notifications.resolve"
        | "notifications.dismiss" => control(p, op).await,
        // This host's questions. Another host's go through `feature`.
        "ask.list" | "ask.get" | "ask.answer" | "ask.launch" => {
            ensure!(host(&p) == "local", "Answer on that host's own route");
            control(p, op).await
        }
        // Try another controller type for a game that ignores its pad: own host only.
        "controllers.try" => {
            ensure!(host(&p) == "local", "Change controllers on their host");
            control(p, op).await
        }
        // Progress records live in the host.
        "progress.get" | "progress.backups.list" | "progress.backups.restore" => {
            control(p, op).await
        }
        "layouts.list" | "layouts.get" | "layouts.set" | "layouts.delete" | "layouts.select" => {
            if host(&p) == "local" {
                control(p, op).await
            } else {
                let game = text(&p, "game")?;
                ensure!(
                    game.len() == 64
                        && game
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    "invalid game id"
                );
                let mut path = format!("/mygs/v1/games/{game}/controller-layouts");
                let (method, body) = match op {
                    "layouts.list" => ("GET", Value::Null),
                    "layouts.select" => {
                        ensure!(
                            p.get("layout_id").is_some(),
                            "layout choice needs an ID or null"
                        );
                        path.push_str("/active");
                        (
                            "PUT",
                            json!({"choice":p["choice"],"layout_id":p["layout_id"]}),
                        )
                    }
                    _ => {
                        let layout = text(&p, "layout_id")?;
                        ensure!(
                            (1..=40).contains(&layout.len())
                                && layout.bytes().all(|b| b.is_ascii_lowercase()
                                    || b.is_ascii_digit()
                                    || b"-_".contains(&b)),
                            "invalid layout id"
                        );
                        path.push('/');
                        path.push_str(layout);
                        match op {
                            "layouts.get" => ("GET", Value::Null),
                            "layouts.set" => ("PUT", p["layout"].clone()),
                            _ => ("DELETE", Value::Null),
                        }
                    }
                };
                feature(&json!({"hostId":host(&p),"method":method,"path":path,"body":body})).await
            }
        }
        // The host settings registry: this device's own host only.
        "settings.definitions"
        | "settings.resolve"
        | "settings.set"
        | "settings.page.list"
        | "settings.page.get"
        | "settings.page.set" => {
            ensure!(host(&p) == "local", "Change settings on their host");
            control(p, op).await
        }
        // What changed in this device's own host's library since the app's cursor.
        "library.changes" => {
            ensure!(host(&p) == "local", "Read library changes on their host");
            control(p, op).await
        }
        // Game information sources and their keys live on this device's own host only.
        "metadata.status"
        | "metadata.set_key"
        | "metadata.clear_key"
        | "metadata.set_enabled"
        | "metadata.set_order"
        | "metadata.test" => {
            ensure!(host(&p) == "local", "Change game information on its host");
            control(p, op).await
        }
        // A picture of the game running on this host; the record itself is `/mygs/v1/play`.
        "play.screenshot" => {
            ensure!(host(&p) == "local", "Take a screenshot on the game's host");
            control(json!({"game": p["game"]}), op).await
        }
        "hosting.get" => control(json!({}), "get-preferences").await,
        "control" => {
            let kind = text(&p, "type")?.to_owned();
            ensure!(allowed_control(&kind), "owner operation is not allowed");
            control(p, &kind).await
        }
        "devices.stream.get" | "devices.stream.set" => {
            if host(&p) == "local" {
                control(p, op).await
            } else {
                let action = if op == "devices.stream.set" {
                    json!({"type":"device_stream_set","values":p["values"]})
                } else {
                    json!({"type":"device_stream_get"})
                };
                remote::remote_reply(host(&p), action, Duration::from_secs(8)).await
            }
        }
        "shortcut.create" => shortcut::create(&p),
        "devices.connection.test" => remote::test_connection(host(&p)).await,
        "feature" => feature(&p).await,
        "metrics" => {
            feature(&json!({"hostId":host(&p),"method":"GET","path":"/mygs/v1/host/metrics"})).await
        }
        "status" => {
            if host(&p) == "local" {
                control(json!({}), "status").await.map(normalize_status)
            } else {
                remote(host(&p), json!({"type":"status"})).await
            }
        }
        "library" => {
            let id = host(&p);
            // The list kept from the host's last answer, with no request: the app draws it
            // at start, before any host is asked.
            if p["cached"] == true {
                let games = json!(games_cache::kept(id)?);
                return Ok(
                    json!({"games":normalize_games(&games, id, false),"online":false,"cached":true}),
                );
            }
            let started = std::time::Instant::now();
            let result =
                feature(&json!({"hostId":id,"method":"GET","path":"/mygs/v1/library"})).await;
            match result {
                Ok(raw) => {
                    let games = normalize_games(&raw, id, true);
                    start_timing(
                        &format!(
                            "library host={} games={}",
                            if id == "local" { "local" } else { "paired" },
                            games.len()
                        ),
                        started,
                    );
                    games_cache::keep(id, &games)?;
                    Ok(json!({"games":games,"online":true}))
                }
                Err(e) => {
                    start_timing("library unanswered", started);
                    let games = normalize_games(&json!(games_cache::kept(id)?), id, false);
                    Ok(json!({"games":games,"online":false,"error":e.to_string()}))
                }
            }
        }
        "receiver.start" => {
            ensure!(!receiver_active(), "receiver is already active");
            let game = text(&p, "gameId")?;
            mygs_library::log::line(
                "launch",
                &format!(
                    "game={} stage=play-pressed host={}",
                    mygs_library::log::short_id(game),
                    host(&p)
                ),
            );
            let action = launch_action(&p)?;
            let take_over = p
                .get("takeOver")
                .map(|value| value.as_bool().context("Invalid take-over choice"))
                .transpose()?
                .unwrap_or(false);
            let take_over_from = take_over_source(&p)?;
            // Watch (Join on a host listing `join-v1`) the game another device plays on that
            // host; Join names the game and lead it saw (`takeOverFrom`).
            let watch = p["watch"].as_bool().unwrap_or(false);
            ensure!(
                take_over || watch || take_over_from.is_none(),
                "Take-over source requires confirmation"
            );
            ensure!(
                !watch || (!take_over && host(&p) != "local"),
                "Watch is for a game on another host"
            );
            let runtime_runner_id = p
                .get("runtimeRunnerId")
                .map(|v| v.as_str().context("Invalid runtime choice"))
                .transpose()?;
            if let Some(id) = runtime_runner_id {
                ensure!(
                    host(&p) == "local" && mygs_runners::valid_attempt_runner_id(id),
                    "Runtime retry is available only on its local host"
                );
            }
            // A local launch gets its download checkpoint from the host.
            let _downloads_hold = hold_downloads_for_launch(host(&p) != "local").await?;
            let mut options = receiver_options(&p).await?;
            if host(&p) != "local" {
                with_game_values(&mut options, &p).await;
            }
            if host(&p) == "local" {
                let mut request = local_launch_request(game, &options)?;
                request["preparation_progress"] = json!(true);
                if take_over {
                    request["take_over"] = json!(true);
                }
                if let Some(from) = take_over_from {
                    request["take_over_from"] = from.clone();
                }
                if let Some(id) = runtime_runner_id {
                    request["runtime_runner_id"] = json!(id);
                }
                if let Some(action) = &action {
                    request["launch_action"] = json!(action);
                }
                let reply = control(request, "start-local-game").await;
                // The game a device streams from this host continues on this host's own
                // player: the host answered with the stream grant.
                let reply = match reply {
                    Ok(grant) if grant["continue_here"] == true => {
                        with_game_values(&mut options, &p).await;
                        processes::play_here(game, options, &grant, None).await
                    }
                    reply => reply,
                };
                mygs_library::log::line(
                    "launch",
                    &format!(
                        "game={} stage=host-replied result={}",
                        mygs_library::log::short_id(game),
                        if reply.is_ok() { "accepted" } else { "refused" }
                    ),
                );
                return reply;
            }
            // Stream to the address that answers now with the member's certificate.
            let (_ep, reached) = connection(host(&p)).await?;
            let address = reached.remote_address().to_string();
            reached.close(0u32.into(), b"done");
            let peer = group::peer(host(&p)).await?;
            let bootstrap = group::receiver_bootstrap(&peer.certificate, None).await?;
            let resume = !take_over && p["resume"].as_bool().unwrap_or(false);
            let mut args = if watch {
                receiver_watch_args(&address, &options)?
            } else {
                receiver_args(&address, game, resume, &options)?
            };
            if take_over {
                args.extend(take_over_args(take_over_from));
            }
            if let Some(from) = take_over_from.filter(|_| watch) {
                args.extend(["--join".into(), from.to_string()]);
            }
            if let Some(action) = action.filter(|_| !resume && !watch) {
                args.extend(["--launch-action".into(), action]);
            }
            let mut command = Command::new(executable(mygs_library::programs::CLIENT)?);
            command.args(args);
            let reply = start_receiver(command, &bootstrap).await;
            mygs_library::log::line(
                "launch",
                &format!(
                    "game={} stage=host-replied result={}",
                    mygs_library::log::short_id(game),
                    if reply.is_ok() { "accepted" } else { "refused" }
                ),
            );
            reply
        }
        "receiver.continue_here" => {
            ensure!(!receiver_active(), "receiver is already active");
            let game = text(&p, "gameId")?;
            let mut options = receiver_options(&p).await?;
            with_game_values(&mut options, &p).await;
            continue_here(game, options, take_over_source(&p)?).await
        }
        "receiver.disconnect" => {
            stop_child(true).await?;
            Ok(json!({"ok":true}))
        }
        "controllers.join" => controller_join::join(&p).await,
        "controllers.leave" => controller_join::leave().await,
        "controllers.swap" => controller_join::swap(&p).await,
        "controllers.leave_host" => controller_join::leave_host(&p).await,
        "controllers.join_host" => controller_join::join_host(&p).await,
        "controllers.status" => controller_join::status().await,
        "session.close" => {
            if host(&p) == "local" {
                control(json!({}), "stop-game").await
            } else {
                remote(host(&p), json!({"type":"close"})).await
            }
        }
        "backend.start" => start_backend().await,
        "host.exit" => {
            let _backend_lifecycle = BACKEND_LIFECYCLE.lock().await;
            stop_for_exit().await?;
            Ok(json!({"ok":true}))
        }
        "backend.stop" => {
            let after_game = match p.get("afterGame") {
                None => false,
                Some(Value::Bool(value)) => *value,
                Some(_) => bail!("afterGame must be a boolean"),
            };
            // Hosting off keeps the host, its library, downloads and local play.
            if !after_game {
                let status = control(json!({}), "status").await?;
                if status["stream_game_running"] == true || status["local_game_running"] == true {
                    // "End game and stop hosting".
                    control(json!({}), "stop-game").await?;
                }
                return control(json!({}), "hosting.disable").await;
            }
            let Ok(pid) = owned_backend_pid() else {
                return control(json!({}), "stop-after-game").await;
            };
            owned_control("stop-after-game", pid, Duration::from_secs(30)).await
        }
        "shutdown" => {
            // App-only shutdown leaves management operations with their owner.
            if p["exitMygs"] == true {
                require_idle_host().await?;
            }
            // Quitting the desktop leaves the host running.
            stop_child(true).await?;
            shutdown_web_sign_in();
            Ok(json!({"ok":true}))
        }
        _ => bail!("unknown desktop operation"),
    }
}
