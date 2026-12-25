//! Launch resolution behind one trait. `DaemonResolver` asks the legacy daemon (today's
//! default); `InProcessResolver` resolves from the in-process library of `myhost host`.
use crate::feature::TrustedClient;
use crate::host_library::InProcessLibrary;
use crate::launch_resolver;
use crate::{CaptureMethod, StreamTarget};
use anyhow::{Context, Result, bail, ensure};
use mss_session::Game;
use mygs_store_contract::StoreId;
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

/// Where a resolved launch came from; decides the session socket and environment rules.
#[derive(Clone, PartialEq, Eq)]
pub enum SessionKind {
    /// A reply without a session plan (legacy contract): no native frames, inherited env kept.
    Daemon,
    /// A game of a store, by store id (an in-process Steam recipe, or an installed Epic game
    /// resolved to the actual runner by Legendary).
    Store(StoreId),
    /// A hand-added local game: no recipe environment, captured like a Steam game.
    Local,
    /// An extension's `launch.plan`: `MSS_SESSION_SOCKET`/`MSS_SESSION_PROTOCOL`.
    Extension,
}

/// The stores whose launch still runs through the host's own Steam and Epic code (launch,
/// progress and Cloud move to `Store::recipe`, `prepare` and `cloud` only once those
/// are faithful and verified on real games). Every check of these ids is such a site.
pub const STEAM_STORE: &str = "steam";
pub const EPIC_STORE: &str = "epic";
/// Those stores' library `source` names (`HostLibrary` entries, and their session wire kinds).
pub const STEAM_SOURCE: &str = "steam";
pub const EPIC_SOURCE: &str = "epicgames";
/// The `applied` key holding [`mss_media::GameRender`] for a streamed Gamescope launch.
pub const GAME_RENDER: &str = "game_render";

/// Older session wire kinds and log names of store sessions: `(store id, wire kind, log name)`.
/// Other stores use their id for both.
const LEGACY_STORE_KINDS: [(&str, &str, &str); 2] = [
    (STEAM_STORE, STEAM_SOURCE, "Steam"),
    (EPIC_STORE, EPIC_SOURCE, "Epic"),
];

impl SessionKind {
    /// The session of a store's game. `id` is a registered store id.
    pub fn store(id: &str) -> Self {
        Self::Store(StoreId::new(id).expect("a valid store id"))
    }
    pub fn is_store(&self, id: &str) -> bool {
        matches!(self, Self::Store(store) if store.as_str() == id)
    }
    fn store_wire(id: &StoreId) -> &str {
        LEGACY_STORE_KINDS
            .iter()
            .find(|(store, ..)| *store == id.as_str())
            .map_or(id.as_str(), |(_, wire, _)| wire)
    }
    /// The inverse of `store_wire`: a legacy wire kind, or another built-in store's own id (GOG,
    /// Amazon). A legacy store's id is not its wire kind (`epic`), so it stays invalid.
    fn from_store_wire(kind: &str) -> Option<Self> {
        if let Some((store, ..)) = LEGACY_STORE_KINDS.iter().find(|(_, wire, _)| *wire == kind) {
            return Some(Self::store(store));
        }
        if LEGACY_STORE_KINDS.iter().any(|(store, ..)| *store == kind) {
            return None;
        }
        crate::host_daemon::store_registry::RESERVED_IDS
            .contains(&kind)
            .then(|| Self::store(kind))
    }
}

impl std::fmt::Debug for SessionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Daemon => f.write_str("Daemon"),
            Self::Local => f.write_str("Local"),
            Self::Extension => f.write_str("Extension"),
            Self::Store(id) => match LEGACY_STORE_KINDS.iter().find(|(s, ..)| *s == id.as_str()) {
                Some((.., name)) => f.write_str(name),
                None => write!(f, "Store({id})"),
            },
        }
    }
}

/// What the session needs beside `mss_session::Game` (STANDARD `launch.plan` result).
#[derive(Clone, Debug, PartialEq)]
pub struct SessionPlan {
    pub kind: SessionKind,
    /// Legacy wire field. Session setup ignores it.
    pub native_frames: bool,
    /// The extension adapter advertised `live` in its hello.
    pub live: bool,
    /// Private handoff from the daemon to the local launcher's guard.
    pub local_session_socket: Option<PathBuf>,
    /// One controller kind per player, as the game will see them.
    pub controllers: Vec<String>,
    /// Store-specific launch facts.
    pub applied: BTreeMap<String, Value>,
    pub standard_output: mygs_page::standard::Applied,
    pub gamescope_args: Vec<String>,
    pub source_output_locked: bool,
    /// Mapping applied before the virtual output; the identity unless the user stored one.
    pub controller_profile: myinput::mapping::Profile,
    pub controller_profile_explicit: bool,
    pub controller_layouts: crate::controller_layouts::Active,
    /// The game's metric catalog as `(key, min_interval_ms)`; the keys a subscription may name.
    pub metrics: Vec<(String, u32)>,
    /// The owner's per-game choice to create every player's controller before the game
    /// starts; None lets the host decide from the game's files (`startup_pads`).
    pub reserve_pads: Option<bool>,
    /// The extension renders HDR10 when this stream is HDR (`extension_hdr::source_hdr`).
    pub source_hdr: bool,
    /// The owner's forced virtual pad (`input.virtual_pad`); None is Automatic.
    pub virtual_pad: Option<myinput::arrival::EmulatorKind>,
    /// The pad kinds the game accepts, in order (`controller_support`);
    /// empty when any pad works.
    pub supported_pads: Vec<myinput::arrival::EmulatorKind>,
    /// Fixed button substitutions for pads that lack a button (`input.pad_substitutions`).
    pub pad_substitutions: bool,
    /// Holding Start switches a pad to mouse mode (`input.pad_mouse_hold`).
    pub pad_mouse_hold: bool,
    /// Seats this session offers (`input.max_controllers`), 1 to 16.
    pub max_controllers: u8,
}

impl SessionPlan {
    pub fn extension_profile(&self) -> Option<&myinput::mapping::Profile> {
        (self.controller_profile_explicit || !self.controller_profile.is_identity())
            .then_some(&self.controller_profile)
    }

    /// A launch the host answered without a session plan: no native frames, no controller.
    pub fn daemon() -> Self {
        Self {
            kind: SessionKind::Daemon,
            ..Self::local()
        }
    }
    pub fn steam() -> Self {
        Self {
            // Launch runs through the host's own Steam/Epic code.
            kind: SessionKind::store(STEAM_STORE),
            ..Self::local()
        }
    }
    pub fn local() -> Self {
        Self {
            kind: SessionKind::Local,
            native_frames: false,
            live: false,
            local_session_socket: None,
            controllers: Vec::new(),
            applied: BTreeMap::new(),
            standard_output: Default::default(),
            gamescope_args: Vec::new(),
            source_output_locked: false,
            controller_profile: Default::default(),
            controller_profile_explicit: false,
            controller_layouts: Default::default(),
            metrics: Vec::new(),
            reserve_pads: None,
            source_hdr: false,
            virtual_pad: None,
            supported_pads: Vec::new(),
            pad_substitutions: true,
            pad_mouse_hold: false,
            max_controllers: myinput::LEGACY_CONTROLLER_SLOTS as u8,
        }
    }
    pub fn epic() -> Self {
        Self {
            // Launch runs through the host's own Steam/Epic code.
            kind: SessionKind::store(EPIC_STORE),
            ..Self::local()
        }
    }
    pub fn standard_capture(&self, local: bool) -> mygs_runners::standard::Capture {
        use mygs_runners::standard::Capture;
        if local {
            Capture::None
        } else {
            Capture::Gamescope
        }
    }
    pub fn virtual_dualsense(&self) -> bool {
        myinput::output::session_output(&self.controllers)
            .is_ok_and(|o| o == myinput::output::VirtualOutput::DualSense)
    }
    /// In-process launches drop inherited `KYTY_*`/`TRACY_*`; the plan env supplies them.
    pub fn scrub_inherited(&self) -> bool {
        self.kind != SessionKind::Daemon
    }

    /// Frame generation, game rate multiple and supersampling, carried in `applied` (`game_render`).
    pub fn game_render(&self) -> mss_media::GameRender {
        self.applied
            .get(GAME_RENDER)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    /// The `session` object `myhost host` adds to a `resolve-launch` reply (never for a
    /// `Daemon` plan, which is the absence of that object).
    pub fn to_wire(&self) -> Value {
        let kind = match &self.kind {
            SessionKind::Extension => "extension",
            SessionKind::Store(id) => SessionKind::store_wire(id),
            SessionKind::Local => "local",
            SessionKind::Daemon => {
                unreachable!("a daemon plan is a reply without a session object")
            }
        };
        let mut applied = self.applied.clone();
        let standard: BTreeMap<String, Value> = serde_json::to_value(&self.standard_output)
            .and_then(serde_json::from_value)
            .expect("standard output serializes as an object");
        applied.extend(standard);
        let wire = WirePlan {
            kind: kind.to_owned(),
            native_frames: self.native_frames,
            controllers: self.controllers.clone(),
            live: self.live,
            local_session_socket: self.local_session_socket.clone(),
            applied,
            gamescope_args: self.gamescope_args.clone(),
            source_output_locked: self.source_output_locked,
            controller_profile: self.extension_profile().cloned(),
            controller_layouts: self.controller_layouts.clone(),
            metrics: self.metrics.clone(),
            reserve_pads: self.reserve_pads,
            source_hdr: self.source_hdr,
            virtual_pad: self.virtual_pad,
            supported_pads: self.supported_pads.clone(),
            pad_substitutions: self.pad_substitutions,
            pad_mouse_hold: self.pad_mouse_hold,
            max_controllers: self.max_controllers,
        };
        serde_json::to_value(wire).expect("session plan serializes as an object")
    }

    /// Parse a private resolver reply. Older replies can omit launch-specific extras like
    /// the live opt-in and socket path. The legacy frame flag has no effect on capture.
    pub fn from_wire(value: &Value) -> Result<Self> {
        // Serde would also take a JSON array; the plan is always an object.
        ensure!(value.is_object(), "invalid session plan");
        let wire: WirePlan =
            serde_json::from_value(value.clone()).context("invalid session plan")?;
        let kind = match wire.kind.as_str() {
            "extension" => SessionKind::Extension,
            "local" => SessionKind::Local,
            kind => SessionKind::from_store_wire(kind).context("invalid session plan kind")?,
        };
        let controller_profile_explicit = wire.controller_profile.is_some();
        let controller_profile = wire.controller_profile.unwrap_or_default();
        crate::controller_layouts::validate_profile(&controller_profile)
            .context("invalid session plan controller profile")?;
        wire.controller_layouts.validate()?;
        ensure!(wire.metrics.len() <= 64, "invalid session plan metrics");
        // Only an extension plan names kinds from an adapter; older kinds of plan parse as before.
        if kind == SessionKind::Extension {
            myinput::output::session_output(&wire.controllers)?;
        }
        let mut applied = wire.applied;
        ensure!(applied.len() <= 64, "too many applied settings");
        let standard = mygs_page::standard::KEYS
            .into_iter()
            .filter_map(|key| applied.remove(key).map(|value| (key.into(), value)))
            .collect();
        let standard_output = serde_json::from_value(Value::Object(standard))
            .context("invalid applied standard output")?;
        ensure!(
            !wire.source_hdr || kind == SessionKind::Extension,
            "source HDR requires an extension"
        );
        ensure!(
            (1..=myinput::MAX_CONTROLLER_SLOTS).contains(&usize::from(wire.max_controllers)),
            "invalid session plan max_controllers"
        );
        ensure!(
            !wire.live || kind == SessionKind::Extension,
            "live session requires an extension"
        );
        ensure!(
            wire.local_session_socket
                .as_ref()
                .is_none_or(|path| wire.live && path.is_absolute()),
            "invalid local session socket"
        );
        Ok(Self {
            kind,
            native_frames: wire.native_frames,
            live: wire.live,
            local_session_socket: wire.local_session_socket,
            controllers: wire.controllers,
            applied,
            standard_output,
            gamescope_args: wire.gamescope_args,
            source_output_locked: wire.source_output_locked,
            controller_profile,
            controller_profile_explicit,
            controller_layouts: wire.controller_layouts,
            metrics: wire.metrics,
            reserve_pads: wire.reserve_pads,
            source_hdr: wire.source_hdr,
            virtual_pad: wire.virtual_pad,
            supported_pads: wire.supported_pads,
            pad_substitutions: wire.pad_substitutions,
            pad_mouse_hold: wire.pad_mouse_hold,
            max_controllers: wire.max_controllers,
        })
    }
}

/// `SessionPlan` on the local socket. Only kind, native_frames and controllers are required;
/// every other key is left out at its default, and a key that is sent must not be null.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WirePlan {
    kind: String,
    native_frames: bool,
    controllers: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    live: bool,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    local_session_socket: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    applied: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gamescope_args: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    source_output_locked: bool,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    controller_profile: Option<myinput::mapping::Profile>,
    #[serde(
        default,
        skip_serializing_if = "crate::controller_layouts::Active::is_empty"
    )]
    controller_layouts: crate::controller_layouts::Active,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    metrics: Vec<(String, u32)>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    reserve_pads: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    source_hdr: bool,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    virtual_pad: Option<myinput::arrival::EmulatorKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    supported_pads: Vec<myinput::arrival::EmulatorKind>,
    #[serde(default = "substitutions_on", skip_serializing_if = "is_on")]
    pad_substitutions: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pad_mouse_hold: bool,
    #[serde(default = "legacy_slots", skip_serializing_if = "is_legacy_slots")]
    max_controllers: u8,
}
/// A key that is sent holds a value: `null` is refused, as before the derive.
fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
fn substitutions_on() -> bool {
    true
}
fn is_on(value: &bool) -> bool {
    *value
}
fn legacy_slots() -> u8 {
    myinput::LEGACY_CONTROLLER_SLOTS as u8
}
fn is_legacy_slots(slots: &u8) -> bool {
    usize::from(*slots) == myinput::LEGACY_CONTROLLER_SLOTS
}

/// Resolution refusals that are not `invalid-launch` (404); carried as typed errors so the
/// host maps them by kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// Local launches must come from the local owner and streamed ones must not (403).
    LocalOwner,
    /// The stream target does not apply (400).
    StreamTarget,
    /// The game belongs to a disabled emulator (409).
    ExtensionDisabled,
    /// The launch action is not one of the game's `launch` actions (400).
    LaunchAction,
    /// The launch needs an unavailable runtime capability (409).
    Unsupported,
}

impl ResolveError {
    pub fn code(self) -> &'static str {
        match self {
            Self::LocalOwner => "invalid-local-owner",
            Self::StreamTarget => "invalid-stream-target",
            Self::ExtensionDisabled => "extension-disabled",
            Self::LaunchAction => "invalid-launch-action",
            Self::Unsupported => mygs_store_contract::codes::UNSUPPORTED,
        }
    }
    pub fn status(self) -> u16 {
        match self {
            Self::LocalOwner => 403,
            Self::StreamTarget => 400,
            Self::ExtensionDisabled => 409,
            Self::LaunchAction => 400,
            Self::Unsupported => 409,
        }
    }
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for ResolveError {}

/// Names of this process's environment the in-process path removes from the game.
pub fn inherited_scrub_names() -> Vec<OsString> {
    scrub_names(std::env::vars_os().map(|(k, _)| k))
}

/// The host's own start variables, and `KYTY_*` and `TRACY_*` names, matched on bytes so
/// non-UTF-8 names are included.
fn scrub_names(names: impl Iterator<Item = OsString>) -> Vec<OsString> {
    use std::os::unix::ffi::OsStrExt;
    names
        .filter(|k| {
            let k = k.as_bytes();
            k.starts_with(b"KYTY_")
                || k.starts_with(b"TRACY_")
                || k.starts_with(b"MYGS_HOST_")
                || k == b"MYGS_PROFILE_DIR"
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_second_try_s_scripts_end_within_the_launch_deadline() {
        let start = std::time::Instant::now();
        let budget = std::time::Duration::from_secs(150);
        assert_eq!(scripts_deadline(start, start, budget), start + budget);
        let later = start + std::time::Duration::from_secs(100);
        assert_eq!(
            scripts_deadline(later, start, budget),
            start + std::time::Duration::from_secs(150)
        );
    }
    #[test]
    fn a_second_steam_preparation_skips_only_the_work_its_first_did() {
        let mut applied = BTreeMap::new();
        applied.insert(
            STEAM_INSTALL_SCRIPTS.into(),
            serde_json::json!({"shared":["228980"]}),
        );
        assert!(first_in_launch(&mut applied, STEAM_SHARED_PREPARED));
        assert!(!first_in_launch(&mut applied, STEAM_SHARED_PREPARED));
        // The setup stays: the Cloud reference reads its shared apps.
        assert!(applied.contains_key(STEAM_INSTALL_SCRIPTS));
    }
    use super::*;

    #[test]
    fn game_render_rides_applied() {
        let mut plan = SessionPlan::local();
        assert!(plan.game_render().is_default());
        let render = mss_media::GameRender {
            frame_generation: 2,
            fps_multiple: 2,
            scale: 150,
            screen: None,
        };
        plan.applied
            .insert(GAME_RENDER.into(), serde_json::to_value(render).unwrap());
        let parsed = SessionPlan::from_wire(&plan.to_wire()).unwrap();
        assert_eq!(parsed.game_render(), render);
    }

    /// Store sessions keep the wire kinds and log names they had as `Steam` and `Epic`.
    #[test]
    fn store_sessions_keep_their_wire_kinds_and_log_names() {
        for (kind, wire, log) in [
            (SessionKind::store(STEAM_STORE), "steam", "Steam"),
            (SessionKind::store(EPIC_STORE), "epicgames", "Epic"),
        ] {
            let plan = SessionPlan {
                kind: kind.clone(),
                ..SessionPlan::local()
            };
            let on_wire = plan.to_wire();
            assert_eq!(on_wire["kind"], wire);
            assert_eq!(SessionPlan::from_wire(&on_wire).unwrap().kind, kind);
            assert_eq!(format!("{kind:?}"), log);
        }
        assert_eq!(SessionPlan::steam().kind, SessionKind::store(STEAM_STORE));
        assert_eq!(SessionPlan::epic().kind, SessionKind::store(EPIC_STORE));
        assert!(SessionKind::store(EPIC_STORE).is_store(EPIC_STORE));
        assert!(!SessionKind::Local.is_store(EPIC_STORE));
        let mut wire = SessionPlan::local().to_wire();
        for store in ["gog", "amazon"] {
            let plan = SessionPlan {
                kind: SessionKind::store(store),
                ..SessionPlan::local()
            };
            let on_wire = plan.to_wire();
            assert_eq!(on_wire["kind"], store);
            assert_eq!(SessionPlan::from_wire(&on_wire).unwrap().kind, plan.kind);
        }
        // Ubisoft, EA and Rockstar are no longer built-in stores.
        for invalid in [
            "epic", "Steam", "", "a b", "daemon", "test", "ubisoft", "ea", "rockstar",
        ] {
            wire["kind"] = invalid.into();
            assert!(SessionPlan::from_wire(&wire).is_err(), "{invalid}");
        }
    }
    use std::os::unix::ffi::OsStringExt;
    #[test]
    fn steams_tool_is_found_inside_a_gamescope_wrapper() {
        let proton = "/s/steamapps/common/Proton - Experimental/proton";
        assert_eq!(
            mygs_store_steam::core_reference::steam_tool_of(
                std::path::Path::new("/opt/gamescope-mygs"),
                &[
                    "-f".into(),
                    "--".into(),
                    proton.into(),
                    "run".into(),
                    "game.exe".into()
                ]
            ),
            Some(PathBuf::from(proton))
        );
        assert_eq!(
            mygs_store_steam::core_reference::steam_tool_of(std::path::Path::new(proton), &[]),
            Some(PathBuf::from(proton))
        );
        assert_eq!(
            mygs_store_steam::core_reference::steam_tool_of(
                std::path::Path::new("/usr/bin/game"),
                &[]
            ),
            None
        );
    }
    #[test]
    fn epic_and_local_launches_record_where_they_already_run() {
        use mygs_library::progress::{Established, HomeRoots, Location, OWNER, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().join("progress"));
        let real = || Ok(HomeRoots::for_home("/home/owner".into()));
        let mut game: Game = serde_json::from_value(serde_json::json!({
            "id": "local1", "name": "Fixture", "executable": "/games/a.exe",
            "env": {"MYGS_ENVIRONMENT_ID": "local-win"}
        }))
        .unwrap();
        establish_current(&store, &SessionKind::Local, &game, None, real).unwrap();
        let record = store.get("local1", OWNER).unwrap().unwrap();
        assert_eq!(
            record.location,
            Location::MygsEnvironment {
                environment_id: "local-win".into()
            }
        );
        assert_eq!(record.established, Established::FirstLaunch);
        assert_eq!(record.game, "local:local1");
        // Established once; a later launch never changes it.
        game.env.clear();
        establish_current(&store, &SessionKind::Local, &game, None, real).unwrap();
        assert_eq!(store.get("local1", OWNER).unwrap().unwrap(), record);
        // A native Epic game keeps the real home.
        game.id = "epic1".into();
        establish_current(&store, &SessionKind::store(EPIC_STORE), &game, None, real).unwrap();
        assert_eq!(
            store.location("epic1").unwrap(),
            Some(Location::Home(HomeRoots::for_home("/home/owner".into())))
        );
        // A Windows Epic game without a MyGS environment records its own prefix.
        let prefix = std::path::Path::new("/home/owner/.config/mygs/epic/prefixes/app");
        game.id = "epic2".into();
        establish_current(
            &store,
            &SessionKind::store(EPIC_STORE),
            &game,
            Some(prefix),
            real,
        )
        .unwrap();
        assert_eq!(
            store.location("epic2").unwrap(),
            Some(Location::Prefix {
                prefix: prefix.into()
            })
        );
        // An older wrong `home` record of a Windows Epic game is corrected once, with no
        // previous copy since nothing moved; one with an environment stays.
        game.id = "epic1".into();
        establish_current(
            &store,
            &SessionKind::store(EPIC_STORE),
            &game,
            Some(prefix),
            real,
        )
        .unwrap();
        let corrected = store.get("epic1", OWNER).unwrap().unwrap();
        assert_eq!(
            corrected.location,
            Location::Prefix {
                prefix: prefix.into()
            }
        );
        assert!(corrected.previous.is_empty());
        game.env
            .insert("MYGS_ENVIRONMENT_ID".into(), "epic-env".into());
        game.id = "epic3".into();
        establish_current(
            &store,
            &SessionKind::store(EPIC_STORE),
            &game,
            Some(prefix),
            real,
        )
        .unwrap();
        assert_eq!(
            store.location("epic3").unwrap(),
            Some(Location::MygsEnvironment {
                environment_id: "epic-env".into()
            })
        );
        // Steam records come from installs, migration and the Steam routes.
        game.id = "steam1".into();
        establish_current(&store, &SessionKind::store(STEAM_STORE), &game, None, real).unwrap();
        assert_eq!(store.get("steam1", OWNER).unwrap(), None);
    }
    #[test]
    fn source_hdr_is_optional_on_the_wire_and_extension_only() {
        let sdr = SessionPlan {
            kind: SessionKind::Extension,
            ..SessionPlan::local()
        };
        assert!(sdr.to_wire().get("source_hdr").is_none());
        let hdr = SessionPlan {
            source_hdr: true,
            ..sdr
        };
        let wire = hdr.to_wire();
        assert_eq!(wire["source_hdr"], Value::Bool(true));
        assert_eq!(SessionPlan::from_wire(&wire).unwrap(), hdr);
        let mut local = SessionPlan::local().to_wire();
        local["source_hdr"] = Value::Bool(true);
        assert!(SessionPlan::from_wire(&local).is_err());
    }
    /// The wire as the hand-written encoder before `WirePlan` sent it, key for key.
    #[test]
    fn every_session_plan_key_keeps_its_wire_bytes() {
        use myinput::arrival::EmulatorKind;
        let mut plan = SessionPlan {
            kind: SessionKind::Extension,
            native_frames: true,
            live: true,
            local_session_socket: Some("/run/user/1000/session.sock".into()),
            controllers: vec!["dualsense".into(), "dualsense".into()],
            gamescope_args: vec!["--hdr-enabled".into()],
            source_output_locked: true,
            controller_profile_explicit: true,
            metrics: vec![("game_fps".into(), 250)],
            reserve_pads: Some(false),
            source_hdr: true,
            virtual_pad: Some(EmulatorKind::Dualsense),
            supported_pads: vec![EmulatorKind::Dualsense, EmulatorKind::Xbox],
            pad_substitutions: false,
            pad_mouse_hold: true,
            max_controllers: 8,
            ..SessionPlan::local()
        };
        plan.applied
            .insert("epic_offline".into(), Value::Bool(false));
        plan.standard_output.fps = Some(60);
        plan.controller_profile.swap_face_buttons = true;
        let expected = serde_json::json!({
            "applied": {"display.fps": 60, "epic_offline": false},
            "controller_profile": serde_json::to_value(&plan.controller_profile).unwrap(),
            "controllers": ["dualsense", "dualsense"],
            "gamescope_args": ["--hdr-enabled"],
            "kind": "extension",
            "live": true,
            "local_session_socket": "/run/user/1000/session.sock",
            "max_controllers": 8,
            "metrics": [["game_fps", 250]],
            "native_frames": true,
            "pad_mouse_hold": true,
            "pad_substitutions": false,
            "reserve_pads": false,
            "source_hdr": true,
            "source_output_locked": true,
            "supported_pads": ["dualsense", "xbox"],
            "virtual_pad": "dualsense",
        });
        let wire = plan.to_wire();
        assert_eq!(
            serde_json::to_string(&wire).unwrap(),
            serde_json::to_string(&expected).unwrap()
        );
        assert_eq!(SessionPlan::from_wire(&wire).unwrap(), plan);
        // The smallest plan sends only the three required keys.
        assert_eq!(
            serde_json::to_string(&SessionPlan::local().to_wire()).unwrap(),
            r#"{"controllers":[],"kind":"local","native_frames":false}"#
        );
        // A key that is sent must hold a value, and every key must be known.
        for (key, value) in [
            ("live", Value::Null),
            ("local_session_socket", Value::Null),
            ("controller_profile", Value::Null),
            ("reserve_pads", Value::Null),
            ("virtual_pad", Value::Null),
            ("supported_pads", Value::Null),
            ("pad_substitutions", Value::Null),
            ("max_controllers", Value::Null),
            ("max_controllers", serde_json::json!(0)),
            ("max_controllers", serde_json::json!(17)),
            ("max_controllers", serde_json::json!(300)),
            ("bogus", Value::Bool(true)),
        ] {
            let mut wire = expected.clone();
            wire[key] = value;
            assert!(SessionPlan::from_wire(&wire).is_err(), "{key}");
        }
        for key in ["kind", "native_frames", "controllers"] {
            let mut wire = expected.clone();
            wire.as_object_mut().unwrap().remove(key);
            assert!(SessionPlan::from_wire(&wire).is_err(), "{key}");
        }
        assert!(SessionPlan::from_wire(&serde_json::json!(["local", false, []])).is_err());
    }
    #[test]
    fn applied_source_output_survives_private_launch_transport() {
        let mut plan = SessionPlan::local();
        plan.applied
            .insert("epic_offline".into(), Value::Bool(false));
        plan.standard_output.resolution = Some("256x240".into());
        plan.standard_output.fps = Some(50);
        plan.gamescope_args = vec!["--framerate-limit".into(), "50".into()];
        plan.source_output_locked = true;
        let wire = plan.to_wire();
        assert_eq!(
            wire["applied"],
            serde_json::json!({"display.resolution":"256x240","display.fps":50,"epic_offline":false})
        );
        assert_eq!(SessionPlan::from_wire(&wire).unwrap(), plan);
        assert!(
            SessionPlan::local()
                .to_wire()
                .get("source_output_locked")
                .is_none()
        );
        assert!(
            SessionPlan::local()
                .to_wire()
                .get("gamescope_args")
                .is_none()
        );
    }
    #[test]
    fn preparation_reads_the_frozen_route_and_never_chooses_one() {
        use mygs_store_steam::policy::Backend;
        let mut plan = SessionPlan::steam();
        assert!(frozen_route(&plan).is_err());
        plan.applied
            .insert("steam_backend".into(), serde_json::json!("standalone"));
        assert_eq!(frozen_route(&plan).unwrap(), Backend::Standalone);
        plan.applied
            .insert("steam_backend".into(), serde_json::json!("hybrid"));
        assert_eq!(frozen_route(&plan).unwrap(), Backend::Hybrid);
        plan.applied
            .insert("steam_backend".into(), serde_json::json!("auto"));
        assert!(frozen_route(&plan).is_err());
    }
    #[tokio::test]
    async fn preparation_does_not_probe_the_session_broker_again() {
        // The daemon verified the broker before the guard started (R7-3); preparation
        // goes straight to the launch's own checks.
        let game: Game = serde_json::from_value(serde_json::json!({
            "id": "steam1", "name": "Fixture", "executable": "/games/a"
        }))
        .unwrap();
        let mut launch = ResolvedLaunch {
            game,
            session: SessionPlan::steam(),
        };
        let mut client = mygs_store_steam::client::PreparedClient::default();
        let error = prepare_steam_launch_with_budget(
            &mut launch,
            &mut client,
            PreparationBudget::Managed,
            None,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.to_string(), "Steam installation mapping unavailable");
    }
    #[tokio::test]
    async fn epic_requirements_install_under_their_stage_and_only_for_epic_launches() {
        use crate::launch_progress::{Plan, stages};
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (installer, done) = (dir.path().join("setup.sh"), dir.path().join("done"));
        let write = |body: &str| {
            std::fs::write(&installer, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&installer, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        let requirement = serde_json::json!({"name":"Visual C++","keys":["vc"],"prefix":dir.path(),
            "executable":installer,"args":[],"cwd":dir.path(),"env":{}});
        let game: Game = serde_json::from_value(serde_json::json!({
            "id": "epic1", "name": "Fixture", "executable": "/games/a"
        }))
        .unwrap();
        let mut launch = ResolvedLaunch {
            game,
            session: SessionPlan::epic(),
        };
        assert!(!epic_requirements_pending(&launch));
        assert_eq!(
            stages(Plan::of(&launch, || false)),
            ["checking", "starting_game", "playing"]
        );
        launch
            .session
            .applied
            .insert("epic_requirements".into(), serde_json::json!([requirement]));
        assert!(epic_requirements_pending(&launch));
        assert_eq!(
            stages(Plan::of(&launch, || false)),
            [
                "checking",
                "installing_requirements",
                "starting_game",
                "playing"
            ]
        );
        write("exit 9");
        let error = prepare_epic_requirements(&launch).await.unwrap_err();
        assert!(error.to_string().contains("Visual C++"), "{error:#}");
        write(&format!("touch {}", done.display()));
        prepare_epic_requirements(&launch).await.unwrap();
        assert!(done.exists());
        // Only an Epic launch carries requirements.
        launch.session.kind = SessionKind::Local;
        assert!(!epic_requirements_pending(&launch));
    }
    /// preparation runs the install script with the launch's own tool; a
    /// failed step is `install-script-failed`, names the step and records nothing, so the
    /// next launch runs it again.
    #[tokio::test]
    async fn steam_install_scripts_run_with_the_launch_tool_and_a_failure_is_typed() {
        let later = || std::time::Instant::now() + std::time::Duration::from_secs(60);
        let dir = tempfile::tempdir().unwrap();
        let (install, prefix, state) = (
            dir.path().join("game"),
            dir.path().join("prefix"),
            dir.path().join("state"),
        );
        for path in [&install, &prefix, &state] {
            std::fs::create_dir_all(path).unwrap();
        }
        let script = install.join("installscript.vdf");
        std::fs::write(
            &script,
            include_bytes!(
                "../../stores/steam/tests/fixtures/install_scripts/rayman-legends-retold.vdf"
            ),
        )
        .unwrap();
        let (tool, calls) = (dir.path().join("proton"), dir.path().join("calls"));
        let write_tool = |status: u8| {
            std::fs::write(
                &tool,
                format!(
                    "echo \"$@ sdl=${{PROTON_PREFER_SDL-unset}}\" >> {}\nexit {status}\n",
                    calls.display()
                ),
            )
            .unwrap();
        };
        let game_exe = install.join("game.exe");
        let game: Game = serde_json::from_value(serde_json::json!({
            "id": "steam1", "name": "Fixture", "executable": "/bin/sh",
            "args": [tool, "waitforexitandrun", game_exe, "-dx12"],
            "env": {"STEAM_COMPAT_DATA_PATH": prefix, "PROTON_PREFER_SDL": "1"},
        }))
        .unwrap();
        let mut launch = ResolvedLaunch {
            game,
            session: SessionPlan::steam(),
        };
        // No scripts: nothing runs.
        apply_steam_install_scripts(&state, "620", &launch, later(), true)
            .await
            .unwrap();
        assert!(!calls.exists());
        launch.session.applied.insert(
            STEAM_INSTALL_SCRIPTS.into(),
            serde_json::json!(mygs_store_steam::install_script::Setup {
                scripts: vec![script],
                shared: vec![],
                language: "english".into(),
                install,
                game: game_exe,
            }),
        );
        write_tool(1);
        let error = apply_steam_install_scripts(&state, "620", &launch, later(), true)
            .await
            .unwrap_err();
        assert!(install_script_failed(&error));
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap();
        assert_eq!(typed.category, mygs_store_contract::ErrorCategory::Conflict);
        assert!(typed.message.contains("\"Registry\""), "{}", typed.message);
        assert!(!state.join("install-scripts/620.json").exists());
        write_tool(0);
        apply_steam_install_scripts(&state, "620", &launch, later(), true)
            .await
            .unwrap();
        assert!(state.join("install-scripts/620.json").exists());
        assert_eq!(
            std::fs::read_to_string(&calls).unwrap().lines().count(),
            2,
            "the retry ran the step again"
        );
        // The game's PROTON_PREFER_SDL does not reach the installer steps.
        assert!(
            std::fs::read_to_string(&calls)
                .unwrap()
                .lines()
                .all(|line| line.ends_with("sdl=unset"))
        );
    }
    fn shared_app_fixture(
        dir: &Path,
        missing: &[&str],
    ) -> (crate::host_daemon::stores::Stores, ResolvedLaunch) {
        use std::os::unix::fs::PermissionsExt;
        let helper = dir.join("helper");
        std::fs::write(
            &helper,
            r#"#!/usr/bin/env python3
import fcntl, json, os, pathlib, sys
root = pathlib.Path(os.environ['MYGS_STEAM_ROOT'])
with (root / 'starts').open('a') as starts:
    print('started', file=starts)
lock = (root / 'helper.lock').open('w')
fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
shared = root.parent / 'library/steamapps/common/Shared'
for line in sys.stdin:
    request = json.loads(line)
    op, payload = request['operation'], request['payload']
    reply = {'id': request['id'], 'ok': True, 'result': {}}
    if op == 'shared_status':
        assert payload['game'] == '620'
        installed = payload['app'] == '42' and (shared / 'setup.vdf').exists()
        reply['result'] = {'current': installed, 'installed': installed,
                           'install_dir': str(shared), 'install_scripts': ['setup.vdf']}
    if op == 'install_shared':
        assert payload['game'] == '620' and pathlib.Path(payload['path']) == root.parent / 'library'
        with (root / 'attempts').open('a') as attempts:
            print(payload['app'], file=attempts)
        if payload['app'] == '42':
            shared.mkdir(exist_ok=True)
            (shared / 'setup.vdf').write_text(r'"InstallScript" { "Registry" { "HKCU\K" { "string" { "root" "%INSTALLDIR%" } } } }')
        elif payload['app'] == '44':
            active = request['id']
            continue
        else:
            reply.update(ok=False, error='No shared depot available')
    if op == 'cancel':
        assert payload['request_id'] == active
        (root / 'cancelled').touch()
        print(json.dumps({'id': active, 'ok': False, 'error': 'Cancelled'}), flush=True)
    print(json.dumps(reply), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stores = crate::host_daemon::stores::Stores::new(
            dir.to_owned(),
            &dir.join("data"),
            Some(helper),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("steam")).unwrap();
        let install = dir.join("library/steamapps/common/Game");
        let prefix = dir.join("prefix");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir(&prefix).unwrap();
        let game = install.join("game.exe");
        let tool = dir.join("tool");
        let calls = dir.join("calls");
        // A registry step imports a UTF-16 .reg file: record its text, unescaped, too.
        std::fs::write(
            &tool,
            "printf '%s\\n' \"$@\" >> \"$CALLS\"\n\
             for a; do case \"$a\" in Z:*.reg) iconv -f UTF-16 -t UTF-8 \"$(printf %s \"$a\" | sed 's/^Z://; s#\\\\#/#g')\" | sed 's/\\\\\\\\/\\\\/g' >> \"$CALLS\";; esac; done\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("steam/library.json"),
            serde_json::json!({"games": [{"app_id": "620", "installed": true,
                "managed": true, "platform": "windows", "install_path": install}]})
            .to_string(),
        )
        .unwrap();
        let mut session = SessionPlan::steam();
        session
            .applied
            .insert("steam_install_path".into(), serde_json::json!(install));
        session
            .applied
            .insert("steam_missing_shared".into(), serde_json::json!(missing));
        session.applied.insert(
            STEAM_INSTALL_SCRIPTS.into(),
            serde_json::json!({"scripts": [], "language": "english", "install": install, "game": game}),
        );
        let launch = ResolvedLaunch {
            session,
            game: serde_json::from_value(serde_json::json!({
                "id": "steam1", "name": "Fixture", "executable": "/bin/sh",
                "args": [tool, game], "env": {"WINEPREFIX": prefix, "CALLS": calls}
            }))
            .unwrap(),
        };
        (stores, launch)
    }

    async fn shared_test_store(
        stores: &crate::host_daemon::stores::Stores,
    ) -> mygs_store_steam::SteamStore {
        mygs_store_steam::SteamStore::new(
            stores.steam_service().await.unwrap(),
            tokio::runtime::Handle::current(),
            mygs_store_steam::HostFacts::from_host(),
        )
    }

    #[tokio::test]
    async fn a_missing_shared_app_is_fetched_before_the_scripts_run() {
        let dir = tempfile::tempdir().unwrap();
        let (stores, mut launch) = shared_app_fixture(dir.path(), &["42"]);
        let store = shared_test_store(&stores).await;
        let install = dir.path().join("library/steamapps/common/Game");
        let (_, missing) = store
            .service()
            .shared_launch_scripts("620", &install, &["42".into()])
            .await;
        assert_eq!(missing, ["42"]);
        launch
            .session
            .applied
            .get_mut(STEAM_INSTALL_SCRIPTS)
            .unwrap()["shared"] =
            serde_json::json!([{"app": "99", "install": dir.path(), "scripts": []}]);
        prepare_steam_shared_apps(
            &stores,
            "620",
            &mut launch.session,
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(missing_shared(&launch.session).unwrap().is_empty());
        let shared = &launch.session.applied[STEAM_INSTALL_SCRIPTS]["shared"];
        assert_eq!(shared[0]["app"], "42");
        assert_eq!(shared[1]["app"], "99");
        apply_steam_install_scripts(
            store.service().root(),
            "620",
            &launch,
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            true,
        )
        .await
        .unwrap();
        let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
        assert!(calls.contains("\\steamapps\\common\\Shared"));
    }

    #[tokio::test]
    async fn shared_app_preparation_does_not_start_a_second_helper() {
        let dir = tempfile::tempdir().unwrap();
        let (stores, mut launch) = shared_app_fixture(dir.path(), &["42"]);
        let store = shared_test_store(&stores).await;
        let root = store.service().root();
        let install = dir.path().join("library/steamapps/common/Game");
        store
            .service()
            .shared_launch_scripts("620", &install, &["42".into()])
            .await;
        let shared = install.with_file_name("Shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::write(shared.join("setup.vdf"), "").unwrap();

        prepare_steam_shared_apps(
            &stores,
            "620",
            &mut launch.session,
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(missing_shared(&launch.session).unwrap().is_empty());
        assert!(!root.join("attempts").exists());
        // Exercise the cached service after preparation to catch an accidental shutdown.
        let (ready, _) = store
            .service()
            .shared_launch_scripts("620", &install, &["42".into()])
            .await;
        assert_eq!(ready.len(), 1);
        assert_eq!(
            std::fs::read_to_string(root.join("starts"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        store.service().shutdown().await;
    }

    #[tokio::test]
    async fn a_stalled_shared_app_is_cancelled_and_install_scripts_run() {
        let dir = tempfile::tempdir().unwrap();
        let (stores, mut launch) = shared_app_fixture(dir.path(), &["44"]);
        let store = shared_test_store(&stores).await;
        let install = dir.path().join("library/steamapps/common/Game");
        store
            .service()
            .shared_launch_scripts("620", &install, &["44".into()])
            .await;
        let script = install.join("setup.vdf");
        std::fs::write(
            &script,
            r#""InstallScript" { "Registry" { "HKCU\K" { "string" { "root" "%INSTALLDIR%" } } } }"#,
        )
        .unwrap();
        launch
            .session
            .applied
            .get_mut(STEAM_INSTALL_SCRIPTS)
            .unwrap()["scripts"] = serde_json::json!([script]);

        use std::time::{Duration, Instant};
        tokio::time::timeout(
            Duration::from_secs(5),
            prepare_steam_shared_apps(
                &stores,
                "620",
                &mut launch.session,
                Duration::from_millis(200),
            ),
        )
        .await
        .expect("shared fetch must leave time for scripts")
        .unwrap();
        assert_eq!(missing_shared(&launch.session).unwrap(), ["44"]);
        assert!(store.service().root().join("cancelled").exists());
        apply_steam_install_scripts(
            store.service().root(),
            "620",
            &launch,
            Instant::now() + Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
        assert!(dir.path().join("calls").exists());
        store.service().shutdown().await;
    }

    #[tokio::test]
    async fn a_shared_app_that_cannot_be_fetched_is_logged_and_the_launch_continues() {
        const CHILD: &str = "MYGS_TEST_SHARED_APP_FALLBACK";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "resolver::tests::a_shared_app_that_cannot_be_fetched_is_logged_and_the_launch_continues",
                    "--exact",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("steam launching without shared app 43")
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (stores, mut launch) = shared_app_fixture(dir.path(), &["43"]);
        let store = shared_test_store(&stores).await;
        let (_cancel, stop) = tokio::sync::watch::channel(false);
        let failed = fetch_steam_shared_apps(
            &store,
            "620",
            &mut launch.session,
            stop,
            tokio::time::Instant::now() + std::time::Duration::from_secs(10),
        )
        .await
        .unwrap();
        store.service().shutdown().await;
        assert_eq!(failed, ["43"]);
        apply_steam_install_scripts(
            store.service().root(),
            "620",
            &launch,
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            true,
        )
        .await
        .unwrap();
        assert!(!dir.path().join("calls").exists());
    }

    #[tokio::test]
    async fn no_missing_shared_apps_fetches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (stores, mut launch) = shared_app_fixture(dir.path(), &[]);
        let store = shared_test_store(&stores).await;
        let (_cancel, stop) = tokio::sync::watch::channel(false);
        let failed = fetch_steam_shared_apps(
            &store,
            "620",
            &mut launch.session,
            stop,
            tokio::time::Instant::now() + std::time::Duration::from_secs(10),
        )
        .await
        .unwrap();
        store.service().shutdown().await;
        assert!(failed.is_empty());
        assert!(!store.service().root().join("attempts").exists());
    }

    #[tokio::test]
    async fn a_shared_app_download_is_cancelled_with_the_launch() {
        let dir = tempfile::tempdir().unwrap();
        let (stores, mut launch) = shared_app_fixture(dir.path(), &["44"]);
        let store = shared_test_store(&stores).await;
        let (cancel, stop) = tokio::sync::watch::channel(false);
        let root = store.service().root();
        let cancel_when_started = async {
            while !root.join("attempts").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            drop(cancel);
        };
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(
                fetch_steam_shared_apps(
                    &store,
                    "620",
                    &mut launch.session,
                    stop,
                    tokio::time::Instant::now() + std::time::Duration::from_secs(10)
                ),
                cancel_when_started,
            )
        })
        .await
        .unwrap();
        store.service().shutdown().await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "Game preparation cancelled"
        );
        assert!(root.join("cancelled").exists());
    }

    #[test]
    fn a_plan_mixing_controller_kinds_is_rejected() {
        let mut plan = SessionPlan::steam();
        plan.kind = SessionKind::Extension;
        plan.controllers = vec!["dualsense".into(), "generic".into()];
        let err = SessionPlan::from_wire(&plan.to_wire())
            .unwrap_err()
            .to_string();
        assert!(err.contains("mixes"), "{err}");
    }
    #[test]
    fn metrics_catalog_survives_the_wire() {
        let mut plan = SessionPlan::steam();
        plan.kind = SessionKind::Extension;
        plan.controllers = vec!["generic".into()];
        plan.metrics = vec![("game_fps".into(), 250), ("gpu_load".into(), 500)];
        let wire = plan.to_wire();
        assert_eq!(SessionPlan::from_wire(&wire).unwrap().metrics, plan.metrics);
        plan.metrics.clear();
        let old = plan.to_wire();
        assert!(old.get("metrics").is_none());
        assert!(SessionPlan::from_wire(&old).unwrap().metrics.is_empty());
        // A plan from the wire with no catalog still subscribes the default pair.
        let mut s = crate::host_daemon::metrics::Subscriptions::new(
            SessionPlan::from_wire(&old).unwrap().metrics,
        );
        assert!(s.changed(false).is_some_and(|(keys, _)| !keys.is_empty()));
    }
    #[test]
    fn scrub_names_match_on_bytes() {
        let odd = OsString::from_vec(b"KYTY_\xff\xfe".to_vec());
        let names = [
            OsString::from("KYTY_A"),
            OsString::from("TRACY_B"),
            OsString::from("PATH"),
            OsString::from("MYKYTY_C"),
            odd.clone(),
        ];
        assert_eq!(
            scrub_names(names.into_iter()),
            vec![OsString::from("KYTY_A"), OsString::from("TRACY_B"), odd]
        );
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedLaunch {
    pub game: Game,
    pub session: SessionPlan,
}

/// One bounded preparation window leaves ten seconds of the admission lease for
/// the guard handshake. A timed-out Cloud request never starts a game on an old lease.
pub async fn prepare_steam_launch(
    launch: &mut ResolvedLaunch,
    client: &mut mygs_store_steam::client::PreparedClient,
    context: Option<&launch_resolver::RuntimeContext>,
) -> Result<Option<mygs_store_steam::standalone::cloud::CloudSession>> {
    prepare_steam_launch_with_budget(launch, client, PreparationBudget::Legacy, context).await
}
#[derive(Clone, Copy)]
pub enum PreparationBudget {
    Legacy,
    Managed,
}
/// The route frozen by resolution; preparation never selects one itself.
fn frozen_route(session: &SessionPlan) -> Result<mygs_store_steam::policy::Backend> {
    match session.applied.get("steam_backend").and_then(Value::as_str) {
        Some("standalone") => Ok(mygs_store_steam::policy::Backend::Standalone),
        Some("hybrid") => Ok(mygs_store_steam::policy::Backend::Hybrid),
        _ => anyhow::bail!("Steam route was not chosen before preparation"),
    }
}
/// Managed calls run under RuntimeContext::prepare_operation's heartbeat/total deadline.
/// Legacy peers retain the old bounded path; no global stream timing changes here.
/// A Cloud refusal never stops the launch: unavailable Cloud plays local and uploads
/// later; an interrupted download gets back the saves from before it, and plays local.
pub async fn prepare_steam_launch_with_budget(
    launch: &mut ResolvedLaunch,
    client: &mut mygs_store_steam::client::PreparedClient,
    budget: PreparationBudget,
    context: Option<&launch_resolver::RuntimeContext>,
) -> Result<Option<mygs_store_steam::standalone::cloud::CloudSession>> {
    use crate::steam_cloud::Next;
    let started = std::time::Instant::now();
    let legacy = matches!(budget, PreparationBudget::Legacy);
    let app = launch
        .game
        .env
        .get("SteamAppId")
        .cloned()
        .unwrap_or_default();
    // A launch that starts on an interrupted download re-downloads it in the first try:
    // that try is the retry.
    let standalone = frozen_route(&launch.session)
        .is_ok_and(|route| route == mygs_store_steam::policy::Backend::Standalone);
    let in_flight = |app: &str| -> Result<bool> {
        crate::steam_cloud::download_in_flight(app.parse()?, standalone)
    };
    let mut result = prepare_steam_once(launch, client, budget, context, started).await;
    for _ in 0..3 {
        let Err(error) = &result else { break };
        let Some(code) = crate::steam_cloud::refusal(error) else {
            break;
        };
        let action = launch
            .session
            .applied
            .get("cloud_action")
            .and_then(Value::as_str);
        // An unreadable journal stops the fallback: it is never taken for a download.
        let in_flight = match in_flight(&app) {
            Ok(in_flight) => in_flight,
            Err(error) => {
                mygs_library::log::line(
                    "steam",
                    &format!("cloud fallback app={app} stopped: journal unreadable: {error:#}"),
                );
                break;
            }
        };
        let next = match crate::steam_cloud::next_step(
            legacy,
            &code,
            started.elapsed(),
            in_flight,
            action,
        ) {
            Next::Stop => break,
            Next::Restore => {
                // A Steam app the failed try started may still write the saves: it closes
                // first. A running Steam app this launch did not start is never restored
                // under.
                if !client
                    .wait_for_closed_steam(std::time::Duration::from_secs(30))
                    .await
                    || (!standalone && mygs_store_steam::client::running())
                {
                    mygs_library::log::line(
                        "steam",
                        &format!("cloud download app={app} not restored: the Steam app runs"),
                    );
                    break;
                }
                // Blocking file work off the async workers, so preparation heartbeats go on;
                // once started it always finishes, even if this launch gives up waiting, and
                // holds the entries' authority until then: nothing else starts on those saves.
                let restored = match app.parse::<u32>() {
                    Ok(id) => tokio::task::spawn_blocking(move || {
                        mygs_store_steam::standalone::cloud::restore_interrupted_for(
                            &mygs_store_steam::default_root()?,
                            id,
                            standalone,
                            &crate::operations::cloud::save_copy,
                        )
                    })
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result),
                    Err(error) => Err(error.into()),
                };
                match restored {
                    // Restored; with no time left to prepare again, the next launch plays.
                    Ok(true)
                        if started.elapsed() + crate::steam_cloud::LOCAL_TRY
                            > crate::admission::PREPARATION_DEADLINE =>
                    {
                        mygs_library::log::line(
                            "steam",
                            &format!("cloud download app={app} restored; no time left to play now"),
                        );
                        break;
                    }
                    Ok(true) => "cloud-local",
                    Ok(false) => break,
                    Err(restore) => {
                        mygs_library::log::line(
                            "steam",
                            &format!("cloud download app={app} not restored: {restore:#}"),
                        );
                        break;
                    }
                }
            }
            Next::Local => {
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "cloud unavailable app={app} reason={code}, playing local, upload later"
                    ),
                );
                "cloud-local"
            }
        };
        launch
            .session
            .applied
            .insert("cloud_action".into(), Value::from(next));
        // A Steam app the failed try started is closing: the next try waits it out, or stops.
        if !client
            .wait_for_closed_steam(std::time::Duration::from_secs(30))
            .await
        {
            mygs_library::log::line(
                "steam",
                &format!(
                    "cloud fallback app={app} stopped: the Steam app it started is still closing"
                ),
            );
            break;
        }
        // The close wait counts: a try that cannot start within the deadline does not.
        if !crate::steam_cloud::try_fits(started.elapsed()) {
            break;
        }
        result = prepare_steam_once(launch, client, budget, context, started).await;
    }
    result
}

async fn prepare_steam_once(
    launch: &mut ResolvedLaunch,
    client: &mut mygs_store_steam::client::PreparedClient,
    budget: PreparationBudget,
    context: Option<&launch_resolver::RuntimeContext>,
    launch_started: std::time::Instant,
) -> Result<Option<mygs_store_steam::standalone::cloud::CloudSession>> {
    use mygs_store_steam::standalone::cloud::{CloudAction, launch_timeout};
    // Launch runs through the host's own Steam/Epic code.
    if !launch.session.kind.is_store(STEAM_STORE) {
        return Ok(None);
    }
    // The daemon verified the session broker just before this launch's guard started
    // (`host_daemon::api` and `control`); acquiring the core proves it again (R7-3).
    let action = CloudAction::from_launch_action(
        launch
            .session
            .applied
            .get("cloud_action")
            .map(|v| v.as_str().context("invalid-launch-action"))
            .transpose()?,
    )?;
    let content = launch
        .session
        .applied
        .get("steam_install_path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("Steam installation mapping unavailable")?;
    let app = launch
        .game
        .env
        .get("SteamAppId")
        .context("Steam app identity unavailable")?
        .clone();
    let prefix = launch
        .game
        .env
        .get("STEAM_COMPAT_DATA_PATH")
        .map(PathBuf::from);
    let backend = frozen_route(&launch.session)?;
    // Old receivers cannot keep admission alive for standalone preparation.
    anyhow::ensure!(
        !matches!(budget, PreparationBudget::Legacy)
            || backend == mygs_store_steam::policy::Backend::Hybrid,
        "Update the MyGS receiver before standalone Steam play"
    );
    // The try was cut mid-request: its core may still write until it is ended.
    let mut cut = false;
    let prepare = async {
        // The shared download needs the game's installation lock, which the client
        // retains once it starts. Give the scripts their own deadline after the fetch.
        let missing = missing_shared(&launch.session)?;
        // At most once per launch: a second preparation does not fetch again.
        if !missing.is_empty()
            && first_in_launch(&mut launch.session.applied, STEAM_SHARED_PREPARED)
        {
            mygs_library::log::stage("prepare.shared_apps", "result=checking");
            let result = async {
                let context = context.context("Steam helper unavailable without an owner host")?;
                let fields = [
                    "steam_install_path",
                    STEAM_MISSING_SHARED,
                    STEAM_INSTALL_SCRIPTS,
                ];
                let applied: BTreeMap<_, _> = fields
                    .into_iter()
                    .filter_map(|key| launch.session.applied.get(key).map(|value| (key, value)))
                    .collect();
                let legacy = matches!(budget, PreparationBudget::Legacy);
                let reply = context
                    .prepare_steam_shared_apps(&app, applied, legacy)
                    .await?;
                for key in [STEAM_MISSING_SHARED, STEAM_INSTALL_SCRIPTS] {
                    if let Some(value) = reply.get(key) {
                        launch.session.applied.insert(key.into(), value.clone());
                    }
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                for id in &missing {
                    log_missing_shared(id, &format!("{error:#}"));
                }
            }
            mygs_library::log::stage(
                "prepare.shared_apps",
                &format!(
                    "result=ready skipped={}",
                    missing_shared(&launch.session)?.len()
                ),
            );
        }
        let (script_budget, installers) = match budget {
            PreparationBudget::Legacy => (std::time::Duration::from_secs(15), false),
            PreparationBudget::Managed => (
                crate::admission::PREPARATION_DEADLINE
                    .saturating_sub(std::time::Duration::from_secs(30)),
                true,
            ),
        };
        // A second try's scripts end within the launch's own deadline too.
        let scripts_deadline =
            scripts_deadline(std::time::Instant::now(), launch_started, script_budget);
        // The scripts run at most once per launch; their setup stays for the Cloud reference.
        let has_install_scripts = launch.session.applied.contains_key(STEAM_INSTALL_SCRIPTS)
            && !launch.session.applied.contains_key(STEAM_SCRIPTS_RAN);
        // Setup can initialize the prefix. Record its launch tool before building the
        // Cloud reference, and keep the tool and environment leased while setup runs.
        let runtime_use = has_install_scripts
            .then(|| {
                mygs_runners::RuntimeManager::from_home()?.hold_for_launch(
                    &launch.game.executable,
                    &launch.game.args,
                    &launch.game.env,
                )
            })
            .transpose()?;
        let environment_lease = if has_install_scripts {
            crate::launch_resolver::environment::GameEnvironmentLease::acquire_for_game(
                &launch.game.env,
                &format!("steam-setup-{app}"),
                &launch.game.id,
            )?
        } else {
            None
        };
        client.use_official_installation(
            launch
                .session
                .applied
                .get("steam_client_owned")
                .and_then(serde_json::Value::as_bool)
                == Some(true),
        );
        // Before the Steam app starts: its Retry needs the Steam app closed.
        if client.official_installation() {
            mygs_store_steam::client::official_progress(
                &app,
                action,
                &crate::operations::cloud::save_copy,
            )
            .await?;
        }
        let reference = if action != mygs_store_steam::standalone::cloud::CloudAction::Local
            && !matches!(budget, PreparationBudget::Legacy)
        {
            let mut mapping = mygs_store_steam::core_reference::ReferenceMapping::for_launch(
                content.clone(),
                prefix.clone(),
                launch.game.env.contains_key("MYGS_ENVIRONMENT_ID"),
                &launch.game.executable,
                &launch.game.args,
            );
            if let Some(setup) = launch.session.applied.get(STEAM_INSTALL_SCRIPTS) {
                let setup: mygs_store_steam::install_script::Setup =
                    serde_json::from_value(setup.clone())
                        .context("Steam install scripts are invalid")?;
                mapping.shared = setup.shared;
            }
            Some(mapping)
        } else {
            None
        };
        // The standalone core names its own start and sign-in; saying it here too would
        // read as a repeat.
        if backend != mygs_store_steam::policy::Backend::Standalone
            && !mygs_store_steam::client::running()
        {
            mygs_library::log::launch_stage("starting_steam");
        }
        mygs_store_steam::client::prepare_into_with_route(
            &app,
            client,
            backend,
            reference.as_ref(),
        )
        .await?;
        client
            .installation
            .as_ref()
            .context("Steam installation lease is unavailable")?
            .revalidate_for(&content, backend)?;
        let environment = client.validate_environment(&app, &launch.game.env);
        mygs_library::log::stage(
            "prepare.environment",
            if environment.is_ok() {
                "result=ready"
            } else {
                "result=failed"
            },
        );
        environment?;
        if has_install_scripts {
            // The steps run through Proton's steam.exe too, which loads the core's steamclient
            // from the core's HOME: without it a machine that never had the Steam app aborts.
            let mut steps = launch.clone();
            client.apply_environment(&mut steps.game.env);
            launch_resolver::without_local_compositor(&mut steps.game);
            apply_steam_install_scripts(
                &mygs_store_steam::default_root()?,
                &app,
                &steps,
                scripts_deadline,
                installers,
            )
            .await?;
            launch
                .session
                .applied
                .insert(STEAM_SCRIPTS_RAN.into(), Value::Bool(true));
        }
        if let Some(lease) = environment_lease {
            lease.release()?;
        }
        drop(runtime_use);
        if backend == mygs_store_steam::policy::Backend::Standalone {
            mygs_library::log::launch_stage("syncing_saves");
        }
        let cloud = if matches!(budget, PreparationBudget::Legacy) {
            client.prepare_cloud_legacy(&app, content, prefix).await?
        } else {
            let transfer = client.prepare_cloud(
                &app,
                content,
                prefix,
                action,
                &crate::operations::cloud::save_copy,
            );
            // Only a standalone launch that began on an interrupted download is cut: its
            // re-download is bounded so the exact restore and a local try still fit.
            let standalone = backend == mygs_store_steam::policy::Backend::Standalone;
            let in_flight = || {
                app.parse().is_ok_and(|id| {
                    crate::steam_cloud::download_in_flight(id, standalone).unwrap_or(false)
                })
            };
            let cut_at = crate::steam_cloud::cut_point(
                launch_started,
                standalone && action != CloudAction::Local && in_flight(),
            )
            .map(tokio::time::Instant::from_std);
            match crate::steam_cloud::cut_when_slow(transfer, cut_at, in_flight).await {
                Some(cloud) => cloud?,
                None => {
                    mygs_library::log::line(
                        "steam",
                        &format!("cloud download app={app} too slow, stopping it"),
                    );
                    cut = true;
                    return Err(launch_timeout());
                }
            }
        };
        client.ready()?;
        client.apply_environment(&mut launch.game.env);
        if let Some((executable, args)) =
            client.wrap_game(&launch.game.executable, &launch.game.args)
        {
            launch.game.executable = executable;
            launch.game.args = args;
        }
        Ok(cloud)
    };
    let result = match budget {
        PreparationBudget::Legacy => {
            tokio::time::timeout(std::time::Duration::from_secs(20), prepare)
                .await
                .map_err(|_| launch_timeout())
                .and_then(|result| result)
        }
        PreparationBudget::Managed => prepare.await,
    };

    if result.is_err()
        && let Err(cleanup) = if cut {
            client.stop_or_kill().await
        } else {
            client.stop().await
        }
    {
        return Err(result
            .err()
            .unwrap()
            .context(format!("Steam cleanup remains quarantined: {cleanup}")));
    }
    match result {
        // A failed install step is the game's, not the route's: retrying runs it again.
        Err(error)
            if backend == mygs_store_steam::policy::Backend::Standalone
                && !install_script_failed(&error) =>
        {
            Err(mygs_store_steam::client::standalone_fallback(
                &mygs_store_steam::default_root()?,
                &app,
                // Only the Steam app's own copy is offered the Steam app.
                client.official_installation()
                    && mygs_store_steam::policy::installed_command().is_some(),
                error,
            ))
        }
        result => result,
    }
}

/// The `applied` key holding the game's [`mygs_store_steam::install_script::Setup`].
pub const STEAM_INSTALL_SCRIPTS: &str = "steam_install_scripts";
pub const STEAM_MISSING_SHARED: &str = "steam_missing_shared";
/// Set once this launch's install scripts ran, so a second preparation skips them.
const STEAM_SCRIPTS_RAN: &str = "steam_install_scripts_ran";
/// Set when this launch's shared apps are prepared, so a second preparation skips that.
const STEAM_SHARED_PREPARED: &str = "steam_shared_apps_prepared";
/// When a try's install scripts must end: its own budget, but never past the launch's
/// preparation deadline less the 30 s the rest of the try needs.
fn scripts_deadline(
    now: std::time::Instant,
    launch_started: std::time::Instant,
    budget: std::time::Duration,
) -> std::time::Instant {
    (now + budget).min(
        launch_started
            + crate::admission::PREPARATION_DEADLINE
                .saturating_sub(std::time::Duration::from_secs(30)),
    )
}
/// `true` the first time per launch, marking `flag` as done; the setup itself stays.
fn first_in_launch(applied: &mut BTreeMap<String, Value>, flag: &str) -> bool {
    applied.insert(flag.into(), Value::Bool(true)).is_none()
}

fn missing_shared(session: &SessionPlan) -> Result<Vec<String>> {
    session
        .applied
        .get(STEAM_MISSING_SHARED)
        .map(|ids| serde_json::from_value(ids.clone()).context("Steam shared apps are invalid"))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(crate) async fn prepare_steam_shared_apps(
    stores: &crate::host_daemon::stores::Stores,
    app: &str,
    session: &mut SessionPlan,
    budget: std::time::Duration,
) -> Result<()> {
    if missing_shared(session)?.is_empty() {
        return Ok(());
    }
    let deadline = tokio::time::Instant::now() + budget;
    let service = tokio::time::timeout_at(deadline, stores.steam_service()).await??;
    let store = mygs_store_steam::SteamStore::new(
        service,
        tokio::runtime::Handle::current(),
        mygs_store_steam::HostFacts::from_host(),
    );
    let mut prepared = session.clone();
    let app = app.to_owned();
    // Disconnect drops this sender. The task still owns the transfer until it has
    // sent cancel and allowed the helper to release the installation lock.
    let (_cancel, stop) = tokio::sync::watch::channel(false);
    *session = tokio::spawn(async move {
        fetch_steam_shared_apps(&store, &app, &mut prepared, stop, deadline).await?;
        Ok::<_, anyhow::Error>(prepared)
    })
    .await??;
    Ok(())
}

fn log_missing_shared(id: &str, cause: &str) {
    mygs_library::log::line(
        "steam",
        &format!("launching without shared app {id}: {cause}"),
    );
}

/// Re-read shared launch facts around the download and keep only usable scripts.
async fn fetch_steam_shared_apps(
    store: &mygs_store_steam::SteamStore,
    app: &str,
    session: &mut SessionPlan,
    mut stop: tokio::sync::watch::Receiver<bool>,
    deadline: tokio::time::Instant,
) -> Result<Vec<String>> {
    let candidates = missing_shared(session)?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let install = session
        .applied
        .get("steam_install_path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .context("Steam installation mapping unavailable")?;
    let install = install.canonicalize().unwrap_or(install);
    let mut setup: Option<mygs_store_steam::install_script::Setup> = session
        .applied
        .get(STEAM_INSTALL_SCRIPTS)
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .context("Steam install scripts are invalid")?;
    let mut scripts = Vec::new();
    let mut failed = Vec::new();
    const FETCH_TIMEOUT: &str = "shared app preparation timed out";
    for id in &candidates {
        let read = || {
            tokio::time::timeout_at(
                deadline,
                store
                    .service()
                    .shared_launch_scripts(app, &install, std::slice::from_ref(id)),
            )
        };
        let current = tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => bail!("Game preparation cancelled"),
            _ = tokio::time::sleep_until(deadline) => Err(FETCH_TIMEOUT),
            facts = read() => facts.map_err(|_| FETCH_TIMEOUT),
        };
        match current {
            Ok((ready, missing)) if missing.is_empty() => {
                scripts.extend(ready);
                continue;
            }
            Err(cause) => {
                log_missing_shared(id, cause);
                failed.push(id.clone());
                continue;
            }
            Ok(_) => {}
        }

        let (cancel_transfer, mut transfer_stop) = tokio::sync::watch::channel(false);
        let transfer = store.fetch_shared_until(id, app, &install, &mut transfer_stop);
        tokio::pin!(transfer);
        let result = tokio::select! {
            biased;
            _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => {
                cancel_transfer.send_replace(true);
                let _ = transfer.await;
                bail!("Game preparation cancelled");
            }
            _ = tokio::time::sleep_until(deadline) => {
                cancel_transfer.send_replace(true);
                let _ = transfer.await;
                log_missing_shared(id, FETCH_TIMEOUT);
                failed.push(id.clone());
                continue;
            }
            result = &mut transfer => result,
        };
        if let Err(error) = result {
            log_missing_shared(
                id,
                if error.detail.is_empty() {
                    &error.message
                } else {
                    &error.detail
                },
            );
            failed.push(id.clone());
            continue;
        }
        let facts = tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => bail!("Game preparation cancelled"),
            _ = tokio::time::sleep_until(deadline) => Err(FETCH_TIMEOUT),
            facts = read() => facts.map_err(|_| FETCH_TIMEOUT),
        };
        let cause = match facts {
            Ok((ready, missing)) if missing.is_empty() => {
                scripts.extend(ready);
                continue;
            }
            Ok(_) => "shared installation is unavailable",
            Err(cause) => cause,
        };
        log_missing_shared(id, cause);
        failed.push(id.clone());
    }
    if let Some(setup) = &mut setup {
        setup
            .shared
            .retain(|group| !candidates.contains(&group.app));
        setup.shared.extend(scripts);
        // Match the order from fresh launch facts so the script record stays stable.
        setup.shared.sort_by(|left, right| left.app.cmp(&right.app));
        session
            .applied
            .insert(STEAM_INSTALL_SCRIPTS.into(), serde_json::to_value(setup)?);
    }
    session
        .applied
        .insert(STEAM_MISSING_SHARED.into(), serde_json::json!(failed));
    Ok(failed)
}

fn install_script_failed(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .is_some_and(|typed| typed.code == mygs_store_contract::codes::INSTALL_SCRIPT_FAILED)
}

/// Runs the game's Steam install scripts in its prefix with the launch's own
/// compatibility tool, before the first launch. Once per prefix and script.
pub async fn apply_steam_install_scripts(
    root: &Path,
    app: &str,
    launch: &ResolvedLaunch,
    deadline: std::time::Instant,
    installers: bool,
) -> Result<()> {
    let Some(setup) = launch.session.applied.get(STEAM_INSTALL_SCRIPTS) else {
        return Ok(());
    };
    let setup =
        serde_json::from_value(setup.clone()).context("Steam install scripts are invalid")?;
    // An installer takes no pad: `PROTON_PREFER_SDL` stays with the game.
    let mut env = launch.game.env.clone();
    env.remove(crate::controller_support::PREFER_SDL);
    let result = mygs_store_steam::install_script::prepare(
        root,
        app,
        &setup,
        mygs_store_steam::install_script::Tool {
            executable: &launch.game.executable,
            args: &launch.game.args,
            env: &env,
            deadline,
            installers,
        },
    )
    .await;
    mygs_library::log::stage(
        "prepare.install_script",
        if result.is_ok() {
            "result=ready"
        } else {
            "result=failed"
        },
    );
    result
}

/// Launches refuse when the game's progress record cannot be read.
pub fn check_progress(launch: &ResolvedLaunch) -> Result<()> {
    if matches!(
        launch.session.kind,
        SessionKind::Daemon | SessionKind::Extension
    ) {
        return Ok(());
    }
    let store = mygs_library::progress::Store::from_home()?;
    store.get(&launch.game.id, mygs_library::progress::OWNER)?;
    if let Err(error) = establish_current(
        &store,
        &launch.session.kind,
        &launch.game,
        epic_prefix(launch).as_deref(),
        crate::operations::progress::real_roots,
    ) {
        // Recording is bookkeeping only; the launch itself is unchanged.
        mygs_library::log::line(
            "progress",
            &format!("MyGS progress: not recorded: {error:#}"),
        );
    }
    Ok(())
}

/// The Wine prefix a Windows Epic game runs in, set at resolution; none for native games.
pub fn epic_prefix(launch: &ResolvedLaunch) -> Option<PathBuf> {
    // Launch runs through the host's own Steam/Epic code.
    (launch.session.kind.is_store(EPIC_STORE))
        .then(|| launch.session.applied.get("epic_prefix")?.as_str())
        .flatten()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// Epic and local games keep progress where they already run: their MyGS environment, the
/// Windows game's own prefix, or the real HOME for native ones. The first launch records it;
/// later launches never change it, except a Windows Epic game recorded as `home` by an older
/// MyGS, whose files never left its prefix.
fn establish_current(
    store: &mygs_library::progress::Store,
    kind: &SessionKind,
    game: &Game,
    prefix: Option<&Path>,
    real: impl FnOnce() -> Result<mygs_library::progress::HomeRoots>,
) -> Result<()> {
    use mygs_library::progress::{Established, Location, OWNER};
    // Epic progress is recorded here by store id; Steam keeps its own records.
    let source = match kind {
        SessionKind::Store(id) if id.as_str() == EPIC_STORE => id.as_str(),
        SessionKind::Local => "local",
        _ => return Ok(()),
    };
    let environment = game.env.get("MYGS_ENVIRONMENT_ID");
    let own_prefix = prefix
        .filter(|_| environment.is_none())
        .map(|prefix| Location::Prefix {
            prefix: prefix.into(),
        });
    if let Some(record) = store.get(&game.id, OWNER)? {
        // Launch runs through the host's own Steam/Epic code.
        if kind.is_store(EPIC_STORE)
            && let (Location::Home(_), Some(location)) = (&record.location, own_prefix)
        {
            store.correct(&game.id, OWNER, location)?;
        }
        return Ok(());
    }
    let location = match (environment, own_prefix) {
        (Some(id), _) => Location::MygsEnvironment {
            environment_id: id.clone(),
        },
        (None, Some(location)) => location,
        (None, None) => Location::Home(real()?),
    };
    store.establish(
        &game.id,
        &format!("{source}:{}", game.id),
        OWNER,
        location,
        Established::FirstLaunch,
    )?;
    Ok(())
}

/// Content mutation protection is independent of bulk-download pause preferences.
pub fn prepare_epic_installation(
    launch: &ResolvedLaunch,
) -> Result<Option<mygs_library::content_lease::ContentLease>> {
    // Launch runs through the host's own Steam/Epic code.
    if !launch.session.kind.is_store(EPIC_STORE) {
        return Ok(None);
    }
    let app = launch
        .session
        .applied
        .get("epic_app_name")
        .and_then(Value::as_str)
        .context("Epic app identity is unavailable")?;
    let root = launch
        .session
        .applied
        .get("epic_state_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .context("Epic state mapping is unavailable")?;
    let directory = launch
        .session
        .applied
        .get("epic_install_path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .context("Epic installation mapping is unavailable")?;
    let lease = mygs_store_epic::read_installation(&root, app)?;
    mygs_store_epic::validate_installation(&root, app, &directory)?;
    Ok(Some(lease))
}

/// The prerequisite installers an Epic launch lists, set at resolution (empty once a
/// prefix has them).
fn epic_requirements(launch: &ResolvedLaunch) -> Vec<mygs_store_epic::Requirement> {
    // Launch runs through the host's own Steam/Epic code.
    if !launch.session.kind.is_store(EPIC_STORE) {
        return Vec::new();
    }
    launch
        .session
        .applied
        .get("epic_requirements")
        .and_then(|list| serde_json::from_value(list.clone()).ok())
        .unwrap_or_default()
}
pub fn epic_requirements_pending(launch: &ResolvedLaunch) -> bool {
    !epic_requirements(launch).is_empty()
}
/// Install the prerequisites of an Epic launch under the launch strip's "Installing
/// requirements". A failure names the requirement and stops the launch.
pub async fn prepare_epic_requirements(launch: &ResolvedLaunch) -> Result<()> {
    let requirements = epic_requirements(launch);
    if requirements.is_empty() {
        return Ok(());
    }
    mygs_library::log::launch_stage("installing_requirements");
    mygs_store_epic::install_requirements(&requirements).await
}

/// Post-play status is recorded without blocking ownership release on a failed
/// transfer. The journal keeps that failure for an explicit later user decision.
pub async fn finish_steam_cloud(
    runtime: &mut mygs_store_steam::standalone::Runtime,
    cloud: Option<&mut mygs_store_steam::standalone::cloud::CloudSession>,
) {
    let Some(cloud) = cloud else {
        return;
    };
    let status =
        cloud
            .finish(runtime)
            .await
            .unwrap_or(mygs_store_steam::standalone::cloud::CloudStatus {
                state: mygs_store_steam::standalone::cloud::CloudState::PendingUpload,
                reason: Some("journal_unavailable".into()),
            });
    mss_media::diagnostics::lifecycle_event(
        || serde_json::json!({"stage":"steam_cloud", "event":"post_play", "state":status.state}),
    );
    if status.state == mygs_store_steam::standalone::cloud::CloudState::PendingUpload {
        mygs_library::log::line(
            "host",
            &format!(
                "{}",
                mygs_store_steam::standalone::cloud::action_required(&status)
            ),
        );
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LaunchRequest<'a> {
    pub client: &'a TrustedClient,
    /// `/mygs/v1` id (bare 64-hex).
    pub game_id: &'a str,
    pub target: Option<StreamTarget>,
    /// Local play on this machine (the local owner identity), not a stream.
    pub local: bool,
    pub capture: CaptureMethod,
    /// A `launch` action of the game's emulator (a launch variant), passed to `launch.plan`.
    pub launch_action: Option<&'a str>,
    /// Owner-local installed runtime for this attempt; never persisted.
    pub runtime_runner_id: Option<&'a str>,
}

pub type ResolveFuture<'a> = Pin<Box<dyn Future<Output = Result<ResolvedLaunch>> + Send + 'a>>;

pub trait LaunchResolver: Send + Sync {
    fn resolve<'a>(&'a self, request: LaunchRequest<'a>) -> ResolveFuture<'a>;
}

/// Today's resolver: `/mygs/internal/resolve-launch` (or `resolve-local-launch`) on `api.sock`.
pub struct DaemonResolver<'a>(pub &'a Path);

impl LaunchResolver for DaemonResolver<'_> {
    fn resolve<'a>(&'a self, request: LaunchRequest<'a>) -> ResolveFuture<'a> {
        Box::pin(async move {
            ensure!(
                request.local || request.runtime_runner_id.is_none(),
                "Runtime retry is owner-local only"
            );
            let (game, plan) = if request.local {
                launch_resolver::resolve_local_planned_attempt(
                    self.0,
                    request.client,
                    request.game_id,
                    request.target,
                    request.launch_action,
                    request.runtime_runner_id,
                )
                .await?
            } else {
                launch_resolver::resolve_planned(
                    self.0,
                    request.client,
                    request.game_id,
                    request.target,
                    Some(request.capture),
                    request.launch_action,
                )
                .await?
            };
            // `myhost host` sends the session plan; the Qt daemon does not.
            let session = plan.unwrap_or_else(SessionPlan::daemon);
            Ok(ResolvedLaunch { game, session })
        })
    }
}

/// Resolution from the in-process library: Steam recipes and extension `launch.plan`.
pub struct InProcessResolver {
    pub library: InProcessLibrary,
    /// `<profile>/clients`: per-device game profiles (read-only here; P3-6 owns writes).
    pub clients: PathBuf,
    /// The local owner identity (`<profile>/local/identity`); local launches must use it and
    /// streamed launches must not (the daemon's `invalid-local-owner` rule).
    pub local_owner: Option<String>,
}

impl LaunchResolver for InProcessResolver {
    fn resolve<'a>(&'a self, request: LaunchRequest<'a>) -> ResolveFuture<'a> {
        Box::pin(async move {
            ensure!(
                launch_resolver::valid_game_id(request.game_id),
                "invalid game identifier"
            );
            // The id alone identifies the device (the daemon ignored the name here).
            ensure!(
                crate::feature::is_uuid_any_case(&request.client.id),
                "invalid trusted client UUID"
            );
            if let Some(target) = request.target {
                target
                    .validate_launch(request.local)
                    .map_err(|_| ResolveError::StreamTarget)?;
            }
            let owner = self.local_owner.as_deref();
            let is_owner = owner == Some(request.client.id.as_str());
            if request.local != is_owner {
                return Err(ResolveError::LocalOwner.into());
            }
            ensure!(
                request.local || request.runtime_runner_id.is_none(),
                "Runtime retry is owner-local only"
            );
            self.library.ensure_loaded().await;
            // The library lock covers only the lookup; `launch.plan` runs without it.
            let (target, data) = {
                let library = self.library.0.lock().await;
                (
                    library.launch_target(&request)?,
                    library.launch_data_home().to_path_buf(),
                )
            };
            let resolved = target
                .resolve(request, &self.clients, &data, Some(&self.library))
                .await?;
            launch_resolver::validate_game(&resolved.game, request.game_id)?;
            Ok(resolved)
        })
    }
}

#[cfg(test)]
#[test]
fn controller_layouts_launch_plan_retains_explicit_extension_identity() {
    let default = myinput::mapping::Profile::keyboard_and_mouse();
    let mut session = SessionPlan::local();
    session.controller_profile_explicit = true;
    session.controller_layouts =
        serde_json::from_value(serde_json::json!({"default":default})).unwrap();
    let parsed = SessionPlan::from_wire(&session.to_wire()).unwrap();
    assert!(parsed.extension_profile().unwrap().is_identity());
    assert_eq!(parsed.controller_layouts.profile(None), Some(&default));

    session.controller_profile_explicit = false;
    let older = SessionPlan::from_wire(&session.to_wire()).unwrap();
    assert!(older.extension_profile().is_none());
    assert_eq!(older.controller_layouts.profile(None), Some(&default));
}
