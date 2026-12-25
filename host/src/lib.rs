//! Versioned control messages. Only configured games can be launched remotely.
pub mod admission;
pub mod capture_restart;
pub mod client_keys;
pub mod controller_actions;
pub mod controller_attachments;
pub mod controller_layouts;
pub mod controller_relay;
mod controller_reply_kinds;
pub mod controller_seats;
pub mod controller_support;
pub mod cursor_apart;
pub mod epic_cloud;
pub mod extension_hdr;
pub mod game_exit;
pub mod game_identity;
pub mod game_program;
pub mod gamescope_env;
pub mod group;
pub mod host_daemon;
pub mod host_library;
pub mod input_latency;
pub mod join;
pub mod launch_hold;
pub mod launch_log;
pub mod launch_progress;
pub mod launch_resolver;
pub mod live_settings;
pub mod local_remote;
pub mod metadata;
pub mod mynav;
pub mod pad_check;
pub mod profile_owner;
pub mod resolver;
pub mod screen_switch;
pub mod sleep_inhibit;
pub mod steam_cloud;
pub mod streamscope;
pub mod take_over;
pub mod window_signal;
use anyhow::{Result, bail};
use mss_session::Game;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, net::SocketAddr, path::Path};
/// The `credential` a self-stream grant sends on loopback (`take_over_worker`); every other
/// caller is known by its certificate and sends none.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamGrant {
    pub device: String,
    pub token: String,
}
impl StreamGrant {
    pub fn is_empty(&self) -> bool {
        self.device.is_empty() && self.token.is_empty()
    }
}
/// A launch refusal: this device's own game is running unwatched; Resume takes it back.
pub const OWN_SESSION_RUNNING: &str = "own-session-running";
/// The environment version for an extension session socket. The Vulkan layer has its own wire.
pub(crate) const EXTENSION_SESSION_PROTOCOL: &str = "2";
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationConfig {
    pub api_socket: std::path::PathBuf,
    pub management_socket: std::path::PathBuf,
    pub local_game_lock: std::path::PathBuf,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    #[serde(default)]
    pub integration: Option<IntegrationConfig>,
    pub bind: SocketAddr,
    pub name: String,
    pub disconnect_grace_secs: u64,
    pub games: Vec<Game>,
    #[serde(default)]
    pub video: mss_media::VideoConfig,
    #[serde(default)]
    pub presentation: mss_media::Presentation,
    #[serde(default)]
    pub local_audio_sink: Option<String>,
    #[serde(default)]
    pub fec_enabled: bool,
    #[serde(default)]
    pub audio_codec: mss_audio::AudioCodec,
    #[serde(default)]
    pub capture_clock: CaptureClockMode,
    /// `hosting.stream_priority`: raise the stream processes.
    #[serde(default)]
    pub stream_priority: mss_media::priority::StreamPriority,
    /// `hosting.encoder_probe`: test-encode once per GPU and driver.
    #[serde(default = "default_true")]
    pub encoder_probe: bool,
    /// `hosting.max_bitrate` and `hosting.max_resolution`: the owner's ceiling over every device.
    #[serde(default, skip_serializing_if = "quality::StreamLimits::is_none")]
    pub limits: quality::StreamLimits,
    #[serde(default = "default_compositor_binary")]
    pub compositor_binary: std::path::PathBuf,
    /// The GPU the daemon chose for games on a multi-GPU host (`hosting.adapter`). Absent
    /// on a single-GPU host, which renders and encodes as it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_gpu: Option<RenderGpu>,
    /// Channels of the game's sink for a surround session: 6 (5.1) or 8 (7.1). Absent is stereo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u8>,
    /// The game's screen at launch before render scale, whatever the stream size: the playing
    /// device's full screen. `None` gives the game the stream size.
    #[serde(skip)]
    pub game_screen: Option<(u32, u32)>,
    /// The game's window was sized to the stream at launch (Tricky Towers): its screen is
    /// never raised to the full screen.
    #[serde(skip)]
    pub keep_game_screen: bool,
}
/// A render node and its Vulkan `vendor:device` for gamescope `--prefer-vk-device`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderGpu {
    pub node: String,
    pub name: String,
    pub vk_device: String,
}
fn default_true() -> bool {
    true
}
impl Default for HostConfig {
    fn default() -> Self {
        Self {
            integration: None,
            bind: "127.0.0.1:48200".parse().unwrap(),
            name: "MyGS".into(),
            disconnect_grace_secs: 20,
            games: vec![],
            video: Default::default(),
            presentation: mss_media::Presentation::Private,
            local_audio_sink: None,
            fec_enabled: false,
            audio_codec: mss_audio::AudioCodec::Opus,
            capture_clock: CaptureClockMode::Legacy,
            stream_priority: Default::default(),
            encoder_probe: true,
            limits: Default::default(),
            compositor_binary: default_compositor_binary(),
            render_gpu: None,
            audio_channels: None,
            game_screen: None,
            keep_game_screen: false,
        }
    }
}
impl HostConfig {
    pub fn validate(&self) -> Result<()> {
        if self.compositor_binary.as_os_str().is_empty() {
            bail!("capture compositor executable must be configured")
        }
        if self.disconnect_grace_secs > 600 {
            bail!("grace must be 0..600 seconds")
        }
        if self.name.is_empty() || self.name.len() > 128 || self.games.len() > 512 {
            bail!("invalid configuration limits")
        }
        if let Some(integration) = &self.integration
            && [
                &integration.api_socket,
                &integration.management_socket,
                &integration.local_game_lock,
            ]
            .iter()
            .any(|path| !path.is_absolute())
        {
            bail!("integration paths must be absolute")
        }
        self.video.validate()?;
        let mut ids = HashSet::new();
        for game in &self.games {
            game.validate_session_environment()?;
            if game.id.is_empty()
                || game.id.len() > 128
                || !ids.insert(&game.id)
                || !game.executable.is_absolute()
            {
                bail!("game ids must be unique and executable paths absolute")
            }
        }
        Ok(())
    }
    pub fn load(path: &Path) -> Result<Self> {
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() > 1024 * 1024 {
            bail!("invalid config file")
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                bail!("config must be owner-only (chmod 600)")
            }
        }
        let c: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        c.validate()?;
        Ok(c)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        use std::io::Write;
        self.validate()?;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(path)?;
        f.write_all(&serde_json::to_vec_pretty(self)?)?;
        f.sync_all()?;
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    /// Read only from a self-stream grant (`StreamGrant`); a member sends none.
    #[serde(default, skip_serializing_if = "StreamGrant::is_empty")]
    pub credential: StreamGrant,
    pub action: Action,
}
/// Receiver-selected host outputs, applied only to a new session.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOutput {
    pub show_local: bool,
    pub local_audio: bool,
    /// Wanted game sound layout, 6 (5.1) or 8 (7.1); sent only to hosts listing
    /// [`AUDIO_LAYOUT_CAPABILITY`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u8>,
}
impl HostOutput {
    pub fn session_config(self, stored: &HostConfig) -> HostConfig {
        let mut session = stored.clone();
        session.presentation = if self.show_local {
            mss_media::Presentation::Mirrored
        } else {
            mss_media::Presentation::Private
        };
        // Resolve the marker on the system server before opening a private graph.
        session.local_audio_sink = self.local_audio.then(|| {
            stored
                .local_audio_sink
                .clone()
                .unwrap_or_else(|| "@DEFAULT_SINK@".into())
        });
        session.audio_channels = self.audio_channels.filter(|n| matches!(n, 6 | 8));
        session
    }
}
pub mod codec_fallback;
pub mod device_stream;
pub mod quality;
pub mod receiver_caps;
pub mod route_bitrate;
pub mod route_path;
pub use mss_window::AspectMode;

/// Session display target. FPS is a capture/presentation ceiling, not guaranteed game throughput.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<quality::VideoOffer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect: Option<AspectMode>,
    /// The playing device's Full screen choice; only a local launch uses it (STANDARD.md 6.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fullscreen: Option<bool>,
    /// The playing device's Hide cursor choice; only a local launch uses it. A stream always hides the host cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_cursor: Option<bool>,
    /// An independently supported refresh rate for the source's local window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vrr: Option<bool>,
    /// The game's Resolution on this device is Follow the game: `width` and
    /// `height` are the device's full screen, the session starts there whatever the device's
    /// stream size on this host, and the host follows the game until a Resolution is picked in
    /// the overlay, which clears this for the rest of the session.
    /// Sent only to a host that lists `mss_transport::FOLLOW_LAUNCH_CAPABILITY`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_game: bool,
    /// The playing device's full screen, landscape: the game's screen at launch
    /// whatever the stream size. Sent only to a host that lists
    /// `mss_transport::LAUNCH_SCREEN_CAPABILITY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<[u32; 2]>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}
impl StreamTarget {
    fn validate_dimensions(self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (64..=8192).contains(&self.width)
                && (64..=8192).contains(&self.height)
                && self.width.is_multiple_of(2)
                && self.height.is_multiple_of(2),
            "stream target dimensions must be even and 64..8192"
        );
        anyhow::ensure!(
            self.screen
                .is_none_or(|screen| screen.iter().all(|side| (64..=16384).contains(side))),
            "stream target screen must be 64..16384"
        );
        Ok(())
    }

    pub fn validate(self) -> anyhow::Result<()> {
        self.validate_dimensions()?;
        anyhow::ensure!(
            self.refresh_rate.is_none() && self.vrr.is_none(),
            "refresh rate and VRR are local launch options"
        );
        // The stream range intersects media support (1..240) and emulator vblank (30..360).
        anyhow::ensure!(
            (30..=240).contains(&self.fps),
            "stream target FPS must be 30..240"
        );
        Ok(())
    }
    pub fn validate_local(self) -> anyhow::Result<()> {
        self.validate_dimensions()?;
        anyhow::ensure!(
            (30..=360).contains(&self.fps),
            "local target FPS must be 30..360"
        );
        anyhow::ensure!(
            self.refresh_rate
                .is_none_or(|rate| (30..=360).contains(&rate)),
            "local refresh rate must be 30..360"
        );
        Ok(())
    }

    pub(crate) fn validate_launch(self, local: bool) -> anyhow::Result<()> {
        if local {
            self.validate_local()
        } else {
            self.validate()
        }
    }

    /// Build a private launch configuration without changing persisted host or game settings.
    pub fn session_config(self, stored: &HostConfig) -> anyhow::Result<HostConfig> {
        self.validate()?;
        let mut session = stored.clone();
        session.video.width = self.width;
        session.video.height = self.height;
        session.video.fps = self.fps;
        session.video.validate()?;
        Ok(session)
    }
    /// Resolve source-reported output once, without changing the saved play profile.
    /// An absent applied field keeps the requested value; malformed reports fail before launch.
    pub fn applied_session_config(
        stored: &HostConfig,
        applied: &mygs_page::standard::Applied,
    ) -> anyhow::Result<HostConfig> {
        let mut session = stored.clone();
        if let Some(resolution) = &applied.resolution {
            (session.video.width, session.video.height) = applied_dimensions(resolution)?;
        }
        if let Some(fps) = applied.fps {
            session.video.fps = fps;
        }
        session.video.validate()?;
        Ok(session)
    }
    /// The launch target supplies the receiver's limits before its stream request arrives.
    pub fn check_source_output(self, effective: &mss_media::VideoConfig) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.width >= effective.width
                && self.height >= effective.height
                && self.fps >= effective.fps,
            mss_transport::QualityRefusal::StreamResumeMismatch
        );
        Ok(())
    }

    /// Source output takes precedence over the receiver's original display request.
    pub fn negotiation_capabilities(
        source_output_changed: bool,
        effective: &mss_media::VideoConfig,
        caps: &ClientCapabilities,
    ) -> anyhow::Result<ClientCapabilities> {
        let mut caps = caps.clone();
        if source_output_changed {
            anyhow::ensure!(
                caps.max_width >= effective.width
                    && caps.max_height >= effective.height
                    && caps.max_fps >= effective.fps,
                mss_transport::QualityRefusal::StreamResumeMismatch
            );
            caps.target_resolution = false;
        }
        Ok(caps)
    }
    /// Pin later screen negotiation to the committed live output, retaining
    /// the launch's non-geometry choices (including its quality offer).
    pub fn with_live_output(previous: Option<Self>, video: &mss_media::VideoConfig) -> Self {
        Self {
            width: video.width,
            height: video.height,
            fps: video.fps,
            quality: previous.and_then(|target| target.quality),
            aspect: previous.and_then(|target| target.aspect),
            fullscreen: previous.and_then(|target| target.fullscreen),
            hide_cursor: previous.and_then(|target| target.hide_cursor),
            refresh_rate: previous.and_then(|target| target.refresh_rate),
            vrr: previous.and_then(|target| target.vrr),
            follow_game: previous.is_some_and(|target| target.follow_game),
            screen: previous.and_then(|target| target.screen),
        }
    }
    pub fn check_capabilities(self, caps: &ClientCapabilities) -> anyhow::Result<()> {
        self.validate()?;
        anyhow::ensure!(
            caps.max_width >= self.width
                && caps.max_height >= self.height
                && caps.max_fps >= self.fps,
            mss_transport::QualityRefusal::StreamResumeMismatch
        );
        anyhow::ensure!(
            !caps.target_resolution
                || (
                    caps.max_width / 2 * 2,
                    caps.max_height / 2 * 2,
                    caps.max_fps
                ) == (self.width, self.height, self.fps),
            mss_transport::QualityRefusal::StreamResumeMismatch
        );
        Ok(())
    }
}
fn applied_dimensions(resolution: &str) -> anyhow::Result<(u32, u32)> {
    use anyhow::Context;
    let (width, height) = resolution
        .split_once('x')
        .context("invalid applied resolution")?;
    anyhow::ensure!(
        width
            .bytes()
            .chain(height.bytes())
            .all(|ch| ch.is_ascii_digit()),
        "invalid applied resolution"
    );
    Ok((
        width.parse().context("invalid applied width")?,
        height.parse().context("invalid applied height")?,
    ))
}

/// The host takes `Action::Watch`: several devices may watch one game (build list 151).
pub const VIEWERS_CAPABILITY: &str = "viewers-v1";
/// Several screens: up to `take_over::MAX_VIEWERS` screens per game,
/// `Action::Watch` takes `join`, the earliest joined screen leads when the lead leaves, and
/// only the lead or the host closes the game for everyone.
pub const JOIN_CAPABILITY: &str = "join-v1";

/// `Reply::role`: which screen of the running game a connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenRole {
    /// Started or took the game, or was promoted: its keyboard, mouse and touch play, and
    /// it may close the game for everyone.
    Lead,
    /// Joined beside the lead: picture, sound and its own controllers; it leaves.
    Joined,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    List,
    Status,
    DeviceStreamGet {},
    DeviceStreamSet {
        values: device_stream::Values,
    },
    ConnectionTest {},
    Feature {
        request: feature::FeatureRequest,
    },
    Launch {
        game: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        take_over: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take_over_from: Option<take_over::TakeOverFrom>,
        /// Opt in to bounded pre-game progress frames. Older peers omit this field.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        preparation_progress: bool,
        /// With `preparation_progress`: frames that name the stages and the note. Sent only
        /// to a host that lists `launch-preparation-v2`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        preparation_stages: bool,
        /// Accepts the bounded compositor readiness wait (game-ready-progress-v1).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        game_ready_progress: bool,
        /// Accepts `progress` on preparing frames (launch-update-progress-v1).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        update_progress: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_target: Option<StreamTarget>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_output: Option<HostOutput>,
        #[serde(default)]
        controller: Option<myinput::DualSenseHidOffer>,
        /// One arrival per controller (at most 4, unique slots); `controller` stays for old clients.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        controllers: Vec<myinput::ControllerArrival>,
        /// Compatibility with older receivers that send a capture choice.
        #[serde(default)]
        capture: CaptureMethod,
        /// A `launch` action of the game's emulator (a launch variant, for example "Launch with cheats").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        launch_action: Option<String>,
    },
    /// Controllers that arrived after the launch.
    Controllers {
        arrivals: Vec<myinput::ControllerArrival>,
    },
    /// Controllers of this device join the running game on this connection, which then
    /// only attaches again and leaves (`controller_attachments`). `session_id` is the game
    /// instance id (the `instance` of `GET /mygs/v1/controller-session`), not the screen's
    /// session id: it stays the same across screen detach, resume and re-stream and changes
    /// when the game ends. The name is kept for the wire. Only to a host listing
    /// `controller_attachments::CAPABILITY`. Replies `controller_attachments::AttachReply`.
    AttachControllers {
        session_id: String,
        #[serde(default)]
        arrivals: Vec<myinput::ControllerArrival>,
    },
    /// On an attached controllers connection: pads that left, as `[slot, generation]` in the
    /// device's own numbering. Reliable and ordered, unlike the input datagrams that only
    /// omit them; a departure of an older generation than the seat holds is ignored. Replies
    /// `controller_attachments::AttachReply`.
    DepartControllers {
        departures: Vec<(u8, u64)>,
    },
    /// The device that launched the game swaps two players (numbered from 1) of its game
    /// instance `session_id`, as of the roster `roster` it read (`Controllers::roster`).
    SwapControllers {
        session_id: String,
        players: [u8; 2],
        roster: u64,
    },
    Resume {
        #[serde(default)]
        controller_identity: Option<String>,
    },
    Stream {
        #[serde(default)]
        capabilities: ClientCapabilities,
    },
    /// Watch the running game beside its screen: the screen's mode and codec, no input from
    /// this connection. Only to a host listing `VIEWERS_CAPABILITY`. Replies like `Stream`,
    /// with `Reply::media_epoch`; refused with `game-on-other-screen` (one screen per game),
    /// `viewers-full`, `viewer-format` or `game-waiting`. Only group members join
    /// (`device-not-allowed` otherwise).
    Watch {
        #[serde(default)]
        capabilities: ClientCapabilities,
        /// The game and lead the device chose Join for (to a host listing
        /// `JOIN_CAPABILITY`); a stale one is refused with the current state.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        join: Option<take_over::TakeOverFrom>,
    },
    /// Change live settings of the running game. Replies with `Reply.settings`.
    #[serde(rename = "session.settings.apply")]
    SessionSettingsApply {
        values: serde_json::Map<String, serde_json::Value>,
    },
    /// Open the reliable event stream for the current session attachment.
    SessionEvents {},
    /// Open the cursor stream of the current session attachment (`cursor_apart`). Only to a
    /// host listing `mss_transport::cursor::CURSOR_APART_CAPABILITY`.
    #[serde(rename = "session.cursor")]
    SessionCursor {},
    /// The screen's decoder gave up on this codec: step down to another one. Only to hosts
    /// listing `mss_transport::LIVE_FORMAT_CAPABILITY`; a `stream.format` follows an ok reply.
    #[serde(rename = "session.decoder_failed")]
    SessionDecoderFailed {},
    /// Attach this USB device of the sender to the host. Only to a host listing
    /// `mss_usbip_relay::CAPABILITY`, from the device playing there, after the host's owner
    /// allowed it (`mss_usbip_relay::ROUTE`). After an ok reply the stream carries the two
    /// kernels' USB/IP bytes until either side closes it.
    #[serde(rename = "session.usb_attach")]
    SessionUsbAttach {
        device: mss_usbip_relay::UsbDevice,
    },
    Close,
    Disconnect,
    /// One trusted group join (`join`), on an unpinned connection with a client
    /// certificate: an alone device asks to join this device or its group.
    GroupAsk {
        name: String,
        kind: feature::DeviceKind,
    },
    /// The side that shows the digits sends its nonce after the commitment.
    GroupNonce {
        request: String,
        /// 32 bytes, lowercase hex.
        nonce: String,
    },
    /// A member invites this alone device into its group.
    GroupInvite {
        group: mss_transport::group::GroupInfo,
        from: String,
        /// The inviting device's kind, shown with its name.
        kind: feature::DeviceKind,
    },
    /// Member to member: show a join request the sender holds. The stream stays open for
    /// `GroupSettled` (sender) or `GroupDecided` (this member).
    GroupOffer {
        request: String,
        requester: mss_transport::group::DeviceCard,
        right: u8,
    },
    GroupSettled {
        request: String,
    },
    /// This member's answer to an offer: the pick (none for Reject) and, for the right pick,
    /// the `add` it signed with every entry it holds, so the holder can count it.
    GroupDecided {
        request: String,
        pick: Option<u8>,
        #[serde(default)]
        entry: Option<mss_transport::group::Entry>,
        #[serde(default)]
        past: Vec<mss_transport::group::Entry>,
    },
    /// Member to member, unsigned: what the sending host plays now. Reply
    /// `{"ok":bool}`; a record about another host is refused.
    NowPlaying {
        record: mss_transport::group::now_playing::NowPlaying,
    },
    /// Anyone, unauthenticated, on a join connection: what this device's mDNS record shows
    /// (`Station::card`). The stream ends after the reply.
    GroupCard {},
}

#[cfg(test)]
mod launch_wire_tests {
    use super::Action;

    #[test]
    fn launch_without_take_over_still_parses() {
        let action: Action = serde_json::from_str(r#"{"type":"launch","game":"g"}"#).unwrap();
        assert!(matches!(
            &action,
            Action::Launch {
                take_over: false,
                take_over_from: None,
                ..
            }
        ));
        assert!(
            serde_json::to_value(action)
                .unwrap()
                .get("take_over")
                .is_none()
        );

        let action: Action =
            serde_json::from_str(r#"{"type":"launch","game":"g","take_over":true}"#).unwrap();
        assert!(matches!(
            &action,
            Action::Launch {
                take_over: true,
                take_over_from: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(action).unwrap()["take_over"], true);
    }
}
/// How the last game session ended, for the device that played it. A device
/// reads it only for its own `session_id`, so a later game cannot relabel an earlier end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEnd {
    pub session_id: String,
    pub reason: mss_transport::CloseReason,
    /// The adapter's declared message for the game's exit code, when it listed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
/// An end id a later host added is no reason to lose the whole status reply: unknown, the
/// end is simply not said (the device shows Game ended).
fn lenient_end<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SessionEnd>, D::Error> {
    Ok(Option::<serde_json::Value>::deserialize(d)?.and_then(|v| serde_json::from_value(v).ok()))
}
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_end"
    )]
    pub session_end: Option<SessionEnd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_interfaces: Option<Vec<mygs_discovery::wake::Interface>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_while_streaming: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<serde_json::Value>,
    pub ok: bool,
    pub message: String,
    pub games: Vec<GameInfo>,
    pub running: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<mss_media::VideoConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_udp: Option<MediaUdp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_capabilities: Option<InputCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<mss_audio::AudioCodec>,
    /// Channels of this attachment's audio when it is surround (6 or 8); absent is stereo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_clock: Option<CaptureClockMode>,
    /// The launch path, using the names understood by older receivers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<String>,
    /// Effective mode for this attachment, including a fixed-only encoder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_bitrate: Option<bool>,
    /// In an HDR stream: whether the game itself is showing HDR now. Absent when unknown
    /// or when the stream is SDR.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hdr: Option<bool>,
    /// The running game's frame rate, so a device that continues it asks at that rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_fps: Option<u32>,
    /// HDR10 mastering display and content light values, sent only to receivers listing
    /// `mss_transport::HDR_METADATA_CAPABILITY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_metadata: Option<mss_media::HdrMetadata>,
    /// Why automatic chose the stream's codec, for the stats overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_delay_samples: Option<u32>,
    /// A `Watch` reply: the epoch the viewer's media carries (the screen's stream may have
    /// advanced past the one its session id names).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_epoch: Option<u64>,
    /// This connection's screen on the running game (`JOIN_CAPABILITY`), in `Watch` and
    /// `Status` replies: `lead` or `joined`. A joined screen reads `lead` here once it was
    /// promoted; absent for any other connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ScreenRole>,
    /// Opus frame duration in ms when it is not 5; only to a receiver that asked with
    /// `audio_frame_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_frame_ms: Option<u8>,
    /// True when this attachment sends no audio; only to a receiver that asked with
    /// `audio: false`, or to a viewer of a screen whose stream has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_off: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_state: Option<MediaState>,
    /// The emulator the host chose for each arrived controller slot.
    #[serde(flatten, with = "controller_reply_kinds::emulators")]
    pub emulators: Vec<(u8, myinput::EmulatorKind)>,
    /// Status only: every `ip:port` a paired device may reach this host at (LAN, then VPN).
    /// Hints, not identity: a connection still checks the pinned certificate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reach: Vec<String>,
    /// Status only: this host's stable names, `name:port` (its Tailscale name). Hints too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reach_names: Vec<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct MediaUdp {
    pub port: u16,
    pub token: u64,
    /// media is sealed with this cipher, keyed from the QUIC session. Sent only to
    /// a receiver listing `media-aead-v1`; absent is clear media as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cipher: Option<mss_transport::MediaCipher>,
}

impl std::fmt::Debug for MediaUdp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaUdp")
            .field("port", &self.port)
            .field("token", &"[redacted]")
            .field("cipher", &self.cipher)
            .finish()
    }
}

/// The new media epoch, dimensions and rate. Codec and HDR are sent only to receivers listing
/// `mss_transport::LIVE_FORMAT_CAPABILITY`; absent, they stay as negotiated.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(from = "SessionEvent", into = "SessionEvent")]
pub struct StreamFormat {
    pub epoch: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: Option<mss_media::VideoCodec>,
    pub hdr: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
enum SessionEvent {
    #[serde(rename = "stream.format")]
    StreamFormat {
        epoch: u64,
        width: u32,
        height: u32,
        fps: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codec: Option<mss_media::VideoCodec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hdr: Option<bool>,
    },
}

impl From<SessionEvent> for StreamFormat {
    fn from(event: SessionEvent) -> Self {
        let SessionEvent::StreamFormat {
            epoch,
            width,
            height,
            fps,
            codec,
            hdr,
        } = event;
        Self {
            epoch,
            width,
            height,
            fps,
            codec,
            hdr,
        }
    }
}

impl From<StreamFormat> for SessionEvent {
    fn from(format: StreamFormat) -> Self {
        let StreamFormat {
            epoch,
            width,
            height,
            fps,
            codec,
            hdr,
        } = format;
        Self::StreamFormat {
            epoch,
            width,
            height,
            fps,
            codec,
            hdr,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GameInfo {
    pub id: String,
    pub name: String,
}
pub fn random_token() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub mod runtime;

pub mod private_file;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoTransport {
    Udp,
    Quic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameCap {
    Single,
    Off,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClientCapabilities {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hdr: bool,
    pub codecs: Vec<mss_media::VideoCodec>,
    pub audio_codecs: Vec<mss_audio::AudioCodec>,
    pub controller_identity: Option<String>,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
    /// The display's exact rate x1000 (59940 for 59.94 Hz), rounding up to `max_fps`. Sent only
    /// to hosts listing `mss_transport::FRACTIONAL_FPS_CAPABILITY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps_millis: Option<u32>,
    /// Receiver sends MediaKind::Control keyframe requests on reference loss.
    pub keyframe_requests: bool,
    /// Wanted video bitrate (1000..=360000 kbps); absent keeps the host value.
    pub bitrate_kbps: Option<u32>,
    /// An explicit change from the screen already attached to this game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_bitrate: Option<bool>,
    /// Receiver opts into live video rate control when no manual rate was supplied.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub adaptive_bitrate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_tag: Option<u64>,
    /// Wanted video codec; must be listed in `codecs`.
    pub preferred_codec: Option<mss_media::VideoCodec>,
    /// Wanted audio codec; must be listed in `audio_codecs`.
    pub audio_codec: Option<mss_audio::AudioCodec>,
    /// Wanted forward error correction; absent keeps the host value.
    pub fec: Option<bool>,
    /// Receiver supports variable-width video XOR parity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_adaptive: Option<bool>,
    /// Receiver wants Reed-Solomon video parity; sent only to a host listing `fec-rs-v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_rs: Option<bool>,
    /// Receiver's audio FEC choice (streaming.audio_fec): true is Reed-Solomon 4 + 2 audio
    /// parity even with `fec` off, false is none. Absent keeps XOR audio following `fec`.
    /// Sent only to a host listing `audio-fec-rs-v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_fec: Option<bool>,
    /// Receiver reads the host's encode time in the `MGS4` video header; sent only to a host
    /// listing `frame-timing-v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_timing: Option<bool>,
    /// Receiver reads capture and encode time in `MGS5`; sent only to a host listing
    /// `frame-timing-v2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_timing_v2: Option<bool>,
    /// Receiver understands the sequence prefix on QUIC media datagrams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_sequence: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_transport: Option<VideoTransport>,
    /// Codecs for which the receiver gates damaged video and requests keyframes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_codecs: Option<Vec<mss_media::VideoCodec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_cap: Option<FrameCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pacing: Option<bool>,
    /// `max_width`/`max_height`/`max_fps` are the wanted stream size and rate.
    pub target_resolution: bool,
    /// Channels the receiver's output plays and wants (6 or 8); sent only to hosts
    /// listing [`AUDIO_LAYOUT_CAPABILITY`]. Absent is stereo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u8>,
    /// Dolby bitstreams (`ac3`, `eac3`) the receiver's output passes through, listed only
    /// when the owner asked for Dolby and no output plays multichannel PCM; sent only to
    /// hosts listing `mss_transport::AUDIO_BITSTREAM_CAPABILITY`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_passthrough: Vec<mss_audio::AudioCodec>,
    /// streaming.audio_frame: the wanted Opus frame duration, 5 or 10 ms; sent only to
    /// hosts listing `mss_transport::AUDIO_FRAME_CAPABILITY`. Absent is 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_frame_ms: Option<u8>,
    /// streaming.audio: false asks for no audio at all; sent only to hosts listing
    /// `mss_transport::AUDIO_OFF_CAPABILITY`. Absent is audio on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<bool>,
    /// What each decoder really plays; sent only to hosts listing `HDR_METADATA_CAPABILITY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoders: Option<Vec<receiver_caps::DecoderReport>>,
    /// Receiver capability strings; sent only to hosts listing `HDR_METADATA_CAPABILITY`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receiver_capabilities: Vec<String>,
}
impl ClientCapabilities {
    /// The HDR10 metadata for an HDR stream to a receiver that lists it; None otherwise.
    pub fn hdr_metadata(&self, video: &mss_media::VideoConfig) -> Option<mss_media::HdrMetadata> {
        let wanted = mss_transport::HDR_METADATA_CAPABILITY;
        let listed = self.receiver_capabilities.iter().any(|c| c == wanted);
        (video.hdr && listed).then_some(mss_media::HdrMetadata::DEFAULT)
    }
}
impl Default for ClientCapabilities {
    fn default() -> Self {
        Self {
            hdr: false,
            codecs: vec![mss_media::VideoCodec::H264],
            audio_codecs: vec![mss_audio::AudioCodec::RawPcm],
            controller_identity: None,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            fps_millis: None,
            keyframe_requests: false,
            bitrate_kbps: None,
            session_bitrate: None,
            adaptive_bitrate: false,
            route_tag: None,
            preferred_codec: None,
            audio_codec: None,
            fec: None,
            fec_adaptive: None,
            fec_rs: None,
            audio_fec: None,
            frame_timing: None,
            frame_timing_v2: None,
            media_sequence: None,
            video_transport: None,
            recovery_codecs: None,
            frame_cap: None,
            pacing: None,
            target_resolution: false,
            decoders: None,
            receiver_capabilities: Vec::new(),
            audio_channels: None,
            audio_passthrough: Vec::new(),
            audio_frame_ms: None,
            audio: None,
        }
    }
}
/// Streamscope keeps frames on the GPU and copies through memory after a GPU failure.
/// All incoming capture choices mean Streamscope. Send the legacy automatic option
/// so older hosts can still choose a compatible path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum CaptureMethod {
    #[default]
    #[serde(rename = "auto")]
    Streamscope,
}

impl<'de> Deserialize<'de> for CaptureMethod {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(deserializer)?;
        Ok(Self::Streamscope)
    }
}

pub fn negotiate_video(
    desired: &mss_media::VideoConfig,
    client: &ClientCapabilities,
) -> Result<mss_media::VideoConfig> {
    use mss_media::VideoCodec;
    if client.codecs.is_empty()
        || client.codecs.len() > 3
        || !(64..=8192).contains(&client.max_width)
        || !(64..=8192).contains(&client.max_height)
        || !(1..=240).contains(&client.max_fps)
        || client
            .fps_millis
            .is_some_and(|millis| millis.div_ceil(1000) != client.max_fps)
        || client
            .decoders
            .as_deref()
            .is_some_and(|d| !receiver_caps::valid(d))
    {
        bail!("invalid decoder capabilities")
    }
    if client
        .bitrate_kbps
        .is_some_and(|b| !(1000..=360_000).contains(&b))
        || client
            .preferred_codec
            .is_some_and(|c| !client.codecs.contains(&c))
    {
        bail!("invalid decoder capabilities")
    }
    desired.validate()?;
    let mut chosen = desired.clone();
    if let Some(kbps) = client.bitrate_kbps {
        chosen.bitrate_kbps = kbps;
    }
    let wanted_codec = client.preferred_codec.unwrap_or(desired.codec);
    chosen.codec = if client.codecs.contains(&wanted_codec) {
        wanted_codec
    } else if client.codecs.contains(&VideoCodec::H264) {
        VideoCodec::H264
    } else {
        client.codecs[0]
    };
    chosen.container = chosen.codec.container();
    if client.target_resolution {
        chosen.width = client.max_width / 2 * 2;
        chosen.height = client.max_height / 2 * 2;
        chosen.fps = client.max_fps;
    } else {
        let ratio = (client.max_width as f64 / desired.width as f64)
            .min(client.max_height as f64 / desired.height as f64)
            .min(1.0);
        chosen.width = ((desired.width as f64 * ratio) as u32 / 2) * 2;
        chosen.height = ((desired.height as f64 * ratio) as u32 / 2) * 2;
        chosen.fps = chosen.fps.min(client.max_fps);
    }
    // The display's exact rate, while the stream runs at the rate it rounds up to.
    chosen.fps_millis = client.fps_millis.filter(|_| chosen.fps == client.max_fps);
    // Older receivers only gate H264. Other codecs need explicit support.
    chosen.idr_on_request = client.keyframe_requests
        && (chosen.codec == VideoCodec::H264
            || client
                .recovery_codecs
                .as_ref()
                .is_some_and(|codecs| codecs.contains(&chosen.codec)));
    let listed = |wanted: &str| client.receiver_capabilities.iter().any(|c| c == wanted);
    // The receiver will report lost frames: the direct NVENC encoder keeps older references.
    chosen.tuning.ref_invalidation =
        chosen.idr_on_request && listed(mss_transport::REF_INVALIDATE_CAPABILITY);
    // intra refresh on top of invalidation, which makes the wave's first frame a true
    // recovery point; only for a receiver whose gates resume at one (it lists
    // `ref-invalidate-v1`). Any other keeps IDR recovery.
    chosen.tuning.intra_refresh =
        chosen.tuning.ref_invalidation && listed(mss_transport::INTRA_REFRESH_CAPABILITY);
    chosen.frame_cap = client.frame_cap == Some(FrameCap::Single);
    // Rows 82 and 85: only what the receiver listed; an older one gets 4:2:0, one slice.
    chosen.chroma_444 = receiver_caps::chroma_444(&client.receiver_capabilities, &chosen);
    chosen.tuning.slices = receiver_caps::slices(&client.receiver_capabilities);
    chosen.validate()?;
    Ok(chosen)
}

pub mod guardian;

pub mod stream_controller_devices;

pub mod startup_pads;
pub mod steam_input_seats;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputCapabilities {
    #[serde(default = "one_controller_slot")]
    pub controller_slots: u8,
    #[serde(default)]
    pub controller_snapshots: bool,
    pub controller: myinput::ControllerCapabilities,
    pub keyboard: bool,
    pub relative_mouse: bool,
    pub mouse_buttons: bool,
    pub scroll: bool,
    pub native_touch: bool,
    /// The compositor takes [`myinput::InputState::pointer`].
    #[serde(default)]
    pub absolute_pointer: bool,
}

fn one_controller_slot() -> u8 {
    1
}

pub mod doctor;

/// Listed in `Reply::server_capabilities` by a host that takes `audio_channels`.
pub const AUDIO_LAYOUT_CAPABILITY: &str = mss_transport::AUDIO_LAYOUT_CAPABILITY;
/// The audio layout of one attachment. Surround needs a surround session, a receiver
/// that asked for it, Opus and the common-clock capture; the receiver gets the smaller
/// of its own and the session's layout. Everyone else gets stereo.
pub fn negotiate_audio_layout(
    session_channels: Option<u8>,
    codec: mss_audio::AudioCodec,
    clock: CaptureClockMode,
    client: &ClientCapabilities,
) -> mss_audio::AudioLayout {
    if codec.is_bitstream() {
        // Negotiated only on a surround session; the encoder takes 5.1.
        return mss_audio::AudioLayout::Surround51;
    }
    match (session_channels, client.audio_channels) {
        (Some(session), Some(wanted))
            if codec == mss_audio::AudioCodec::Opus && clock == CaptureClockMode::Common =>
        {
            mss_audio::AudioLayout::from_channels(wanted.min(session)).unwrap_or_default()
        }
        _ => mss_audio::AudioLayout::Stereo,
    }
}
/// The Dolby bitstream of one attachment, replacing the codec of [`negotiate_audio`].
/// Only on a surround session with the common-clock capture, for a receiver that lists a
/// passthrough format and no multichannel PCM output; AC3 before E-AC3, as every ARC
/// device takes it. It adds latency (32 ms frames), so anyone else keeps Opus or PCM.
pub fn negotiate_audio_bitstream(
    session_channels: Option<u8>,
    clock: CaptureClockMode,
    client: &ClientCapabilities,
) -> Option<mss_audio::AudioCodec> {
    use mss_audio::AudioCodec::{Ac3, Eac3};
    let surround = session_channels.is_some_and(|n| n >= 6) && clock == CaptureClockMode::Common;
    let stereo_pcm = client.audio_channels.is_none_or(|n| n < 6);
    (surround && stereo_pcm)
        .then(|| {
            [Ac3, Eac3]
                .into_iter()
                .find(|c| client.audio_passthrough.contains(c))
        })
        .flatten()
}
/// How one attachment sends its audio, beside its codec and layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPlan {
    /// The receiver asked for no audio: nothing is encoded or sent.
    pub off: bool,
    /// Opus frame duration, 5 or 10 ms.
    pub frame_ms: u8,
    /// Surround Opus at its high-quality bitrate.
    pub high_quality: bool,
}
impl Default for AudioPlan {
    /// Today's stream: audio on, 5 ms frames, the layout's usual bitrate.
    fn default() -> Self {
        Self {
            off: false,
            frame_ms: 5,
            high_quality: false,
        }
    }
}
impl AudioPlan {
    /// The reply's `audio_frame_ms` and `audio_off`: said only to a receiver that asked.
    pub fn reply_fields(self) -> (Option<u8>, Option<bool>) {
        (
            (self.frame_ms != 5).then_some(self.frame_ms),
            self.off.then_some(true),
        )
    }
}
/// 10 ms frames only for common-clock Opus a receiver asked for (PCM, Dolby and the legacy
/// capture keep their framing). High-quality surround only on a high video bitrate to a
/// receiver not flagged slow: one that decodes video in software or asked for 10 ms frames.
pub fn negotiate_audio_plan(
    codec: mss_audio::AudioCodec,
    layout: mss_audio::AudioLayout,
    clock: CaptureClockMode,
    video_kbps: u32,
    client: &ClientCapabilities,
) -> AudioPlan {
    let opus = codec == mss_audio::AudioCodec::Opus && clock == CaptureClockMode::Common;
    let frame_ms = if opus && client.audio_frame_ms == Some(10) {
        10
    } else {
        5
    };
    let slow = frame_ms == 10
        || client
            .receiver_capabilities
            .iter()
            .any(|c| c.starts_with(mss_transport::DECODE_SLICES_PREFIX));
    AudioPlan {
        off: client.audio == Some(false),
        frame_ms,
        high_quality: opus
            && layout != mss_audio::AudioLayout::Stereo
            && video_kbps >= mss_audio::HIGH_QUALITY_VIDEO_KBPS
            && !slow,
    }
}
pub fn negotiate_audio(
    desired: mss_audio::AudioCodec,
    client: &ClientCapabilities,
) -> Result<mss_audio::AudioCodec> {
    use mss_audio::AudioCodec;
    if client.audio_codecs.is_empty()
        || client.audio_codecs.len() > 2
        || client.audio_codecs.iter().any(|c| c.is_bitstream())
        || client.audio_passthrough.len() > 2
        || client.audio_passthrough.iter().any(|c| !c.is_bitstream())
    {
        bail!("invalid audio decoder capabilities")
    }
    if client
        .audio_codec
        .is_some_and(|c| !client.audio_codecs.contains(&c))
    {
        bail!("invalid audio decoder capabilities")
    }
    let desired = client.audio_codec.unwrap_or(desired);
    if client.audio_codecs.contains(&desired) {
        Ok(desired)
    } else if client.audio_codecs.contains(&AudioCodec::RawPcm) {
        Ok(AudioCodec::RawPcm)
    } else {
        Ok(AudioCodec::Opus)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureClockMode {
    Common,
    #[default]
    Legacy,
}

fn default_compositor_binary() -> std::path::PathBuf {
    "gamescope".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaState {
    Starting,
    Streaming,
    Failed,
}

pub mod bootstrap;

pub mod feature;

pub mod management;

#[cfg(test)]
mod negotiation_tests {
    use super::*;
    use mss_audio::AudioCodec;
    use mss_media::VideoCodec;
    #[test]
    fn audio_plan_frames_quality_and_off_follow_the_receiver() {
        use mss_audio::{AudioCodec::*, AudioLayout::*};
        let common = CaptureClockMode::Common;
        let plan = |codec, layout, clock, kbps, client: &ClientCapabilities| {
            negotiate_audio_plan(codec, layout, clock, kbps, client)
        };
        let old = ClientCapabilities::default();
        // An old receiver: 5 ms, audio on, and nothing new in the reply.
        let today = plan(Opus, Stereo, common, 80_000, &old);
        assert_eq!(
            (today.frame_ms, today.off, today.high_quality),
            (5, false, false)
        );
        assert_eq!(today.reply_fields(), (None, None));
        let ten = ClientCapabilities {
            audio_frame_ms: Some(10),
            ..Default::default()
        };
        assert_eq!(
            plan(Opus, Stereo, common, 20_000, &ten).reply_fields(),
            (Some(10), None)
        );
        for (codec, clock) in [
            (RawPcm, common),
            (Ac3, common),
            (Opus, CaptureClockMode::Legacy),
        ] {
            assert_eq!(plan(codec, Stereo, clock, 20_000, &ten).frame_ms, 5);
        }
        // High-quality surround: high video bitrate and a receiver not flagged slow.
        assert!(plan(Opus, Surround51, common, 80_000, &old).high_quality);
        assert!(!plan(Opus, Surround51, common, 20_000, &old).high_quality);
        assert!(!plan(Opus, Surround51, common, 80_000, &ten).high_quality);
        let software = ClientCapabilities {
            receiver_capabilities: vec!["decode-slices-4".into()],
            ..Default::default()
        };
        assert!(!plan(Opus, Surround71, common, 80_000, &software).high_quality);
        assert!(!plan(Opus, Stereo, common, 80_000, &old).high_quality);
        let off = ClientCapabilities {
            audio: Some(false),
            ..Default::default()
        };
        assert_eq!(
            plan(Opus, Stereo, common, 20_000, &off).reply_fields(),
            (None, Some(true))
        );
        let wire = serde_json::to_string(&old).unwrap();
        assert!(!wire.contains("audio_frame_ms") && !wire.contains("\"audio\""));
    }
    fn caps() -> ClientCapabilities {
        ClientCapabilities {
            codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
            audio_codecs: vec![AudioCodec::RawPcm, AudioCodec::Opus],
            ..Default::default()
        }
    }
    #[test]
    fn legacy_launch_capture_values_all_mean_streamscope() {
        for value in [
            None,
            Some(serde_json::json!("auto")),
            Some(serde_json::json!("compositor")),
            Some(serde_json::json!("compositor_gpu")),
            Some(serde_json::json!("direct")),
            Some(serde_json::json!("future")),
            Some(serde_json::Value::Null),
            Some(serde_json::json!({"old": true})),
        ] {
            let mut launch = serde_json::json!({"type":"launch", "game":"fixture"});
            if let Some(value) = value {
                launch["capture"] = value;
            }
            let Action::Launch { capture, .. } = serde_json::from_value(launch).unwrap() else {
                panic!("expected a launch");
            };
            assert_eq!(capture, CaptureMethod::Streamscope);
        }
        assert_eq!(
            serde_json::to_value(CaptureMethod::Streamscope).unwrap(),
            "auto"
        );
    }
    #[test]
    fn fixed_source_output_controls_launch_and_negotiation_without_mutating_defaults() {
        let saved = HostConfig::default();
        let target = StreamTarget {
            quality: None,
            width: 1920,
            height: 1080,
            fps: 120,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
        };
        let requested = target.session_config(&saved).unwrap();
        let applied = mygs_page::standard::Applied {
            resolution: Some("256x240".into()),
            fps: Some(60),
            ..Default::default()
        };
        let effective = StreamTarget::applied_session_config(&requested, &applied).unwrap();
        assert_eq!(
            (
                effective.video.width,
                effective.video.height,
                effective.video.fps
            ),
            (256, 240, 60)
        );
        let capabilities = ClientCapabilities {
            max_width: 1920,
            max_height: 1080,
            max_fps: 120,
            target_resolution: true,
            ..caps()
        };
        target.check_capabilities(&capabilities).unwrap();
        let transport =
            StreamTarget::negotiation_capabilities(true, &effective.video, &capabilities).unwrap();
        let negotiated = negotiate_video(&effective.video, &transport).unwrap();
        assert_eq!(
            (negotiated.width, negotiated.height, negotiated.fps),
            (256, 240, 60)
        );
        assert!(capabilities.target_resolution);
        assert!(
            StreamTarget::negotiation_capabilities(
                true,
                &effective.video,
                &ClientCapabilities {
                    max_width: 128,
                    ..capabilities.clone()
                }
            )
            .is_err()
        );
        assert!(
            StreamTarget::negotiation_capabilities(false, &requested.video, &capabilities)
                .unwrap()
                .target_resolution
        );
        assert_eq!(
            (
                requested.video.width,
                requested.video.height,
                requested.video.fps
            ),
            (1920, 1080, 120)
        );
        assert_eq!(
            serde_json::to_value(saved).unwrap(),
            serde_json::to_value(HostConfig::default()).unwrap()
        );
        let changed_receiver = ClientCapabilities {
            max_fps: 60,
            ..capabilities
        };
        assert!(target.check_capabilities(&changed_receiver).is_err());
    }
    #[test]
    fn invalid_applied_output_is_rejected_before_launch() {
        use mygs_page::standard::Applied;
        for resolution in ["256", "0x240", "current"] {
            assert!(
                StreamTarget::applied_session_config(
                    &HostConfig::default(),
                    &Applied {
                        resolution: Some(resolution.into()),
                        ..Default::default()
                    },
                )
                .is_err()
            );
        }
        assert!(
            StreamTarget::applied_session_config(
                &HostConfig::default(),
                &Applied {
                    fps: Some(0),
                    ..Default::default()
                },
            )
            .is_err()
        );
    }
    #[test]
    fn hdr_metadata_reaches_only_receivers_that_list_it() {
        let hdr = mss_media::VideoConfig {
            hdr: true,
            ..Default::default()
        };
        // An old receiver sends no capability list and gets no new reply field.
        let old: ClientCapabilities = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(old.hdr_metadata(&hdr), None);
        let reply = Reply {
            hdr_metadata: old.hdr_metadata(&hdr),
            ..Default::default()
        };
        assert!(
            serde_json::to_value(&reply)
                .unwrap()
                .get("hdr_metadata")
                .is_none()
        );
        let new = ClientCapabilities {
            receiver_capabilities: vec![mss_transport::HDR_METADATA_CAPABILITY.into()],
            ..caps()
        };
        assert_eq!(new.hdr_metadata(&mss_media::VideoConfig::default()), None);
        let reply = Reply {
            hdr_metadata: new.hdr_metadata(&hdr),
            ..Default::default()
        };
        let wire = serde_json::to_value(&reply).unwrap();
        assert_eq!(wire["hdr_metadata"]["max_luminance"], 10_000_000);
        let parsed: Reply = serde_json::from_value(wire).unwrap();
        assert_eq!(parsed.hdr_metadata, Some(mss_media::HdrMetadata::DEFAULT));
        // The empty list stays off the wire for old hosts.
        assert!(
            serde_json::to_value(caps())
                .unwrap()
                .get("receiver_capabilities")
                .is_none()
        );
    }
    #[test]
    fn absent_fields_keep_old_behaviour() {
        let desired = mss_media::VideoConfig {
            width: 2560,
            height: 1440,
            ..Default::default()
        };
        let v = negotiate_video(&desired, &caps()).unwrap();
        assert_eq!(
            (v.width, v.height, v.bitrate_kbps, v.codec),
            (1920, 1080, 12000, VideoCodec::H264)
        );
        assert_eq!(
            negotiate_audio(AudioCodec::Opus, &caps()).unwrap(),
            AudioCodec::Opus
        );
    }
    #[test]
    fn codec_and_bitrate_are_honoured() {
        let c = ClientCapabilities {
            preferred_codec: Some(VideoCodec::Hevc),
            bitrate_kbps: Some(50_000),
            ..caps()
        };
        let v = negotiate_video(&Default::default(), &c).unwrap();
        assert_eq!((v.codec, v.bitrate_kbps), (VideoCodec::Hevc, 50_000));
        for kbps in [180_000, 240_000, 360_000] {
            let c = ClientCapabilities {
                bitrate_kbps: Some(kbps),
                ..caps()
            };
            assert_eq!(
                negotiate_video(&Default::default(), &c)
                    .unwrap()
                    .bitrate_kbps,
                kbps
            );
        }
    }
    #[test]
    fn invalid_choices_are_rejected() {
        for kbps in [999, 360_001] {
            let c = ClientCapabilities {
                bitrate_kbps: Some(kbps),
                ..caps()
            };
            assert!(negotiate_video(&Default::default(), &c).is_err());
        }
        let c = ClientCapabilities {
            preferred_codec: Some(VideoCodec::Av1),
            ..caps()
        };
        assert!(negotiate_video(&Default::default(), &c).is_err());
        let c = ClientCapabilities {
            audio_codecs: vec![AudioCodec::RawPcm],
            audio_codec: Some(AudioCodec::Opus),
            ..caps()
        };
        assert!(negotiate_audio(AudioCodec::RawPcm, &c).is_err());
    }
    #[test]
    fn fps_millis_is_optional_and_carries_the_display_fraction() {
        let without: ClientCapabilities = serde_json::from_value(serde_json::json!({
            "codecs": ["h264"], "max_width": 1920, "max_height": 1080, "max_fps": 60
        }))
        .unwrap();
        assert_eq!(without.fps_millis, None);
        let wire = serde_json::to_string(&without).unwrap();
        assert!(!wire.contains("fps_millis"));
        let v = negotiate_video(&Default::default(), &without).unwrap();
        assert_eq!((v.fps, v.fps_millis, v.frame_rate()), (60, None, (60, 1)));
        let with: ClientCapabilities = serde_json::from_value(serde_json::json!({
            "codecs": ["h264"], "max_width": 1920, "max_height": 1080, "max_fps": 60,
            "fps_millis": 59940
        }))
        .unwrap();
        let v = negotiate_video(&Default::default(), &with).unwrap();
        assert_eq!(
            (v.fps, v.fps_millis, v.frame_rate()),
            (60, Some(59_940), (60_000, 1001))
        );
        // A host rate below the display's drops the fraction.
        let desired = mss_media::VideoConfig {
            fps: 30,
            ..Default::default()
        };
        assert_eq!(negotiate_video(&desired, &with).unwrap().fps_millis, None);
        // The fraction must round up to max_fps.
        for millis in [59_000, 60_001, 119_880] {
            let c = ClientCapabilities {
                fps_millis: Some(millis),
                ..with.clone()
            };
            assert!(
                negotiate_video(&Default::default(), &c).is_err(),
                "{millis}"
            );
        }
    }
    #[test]
    fn target_resolution_can_exceed_host_default() {
        let c = ClientCapabilities {
            max_width: 2561,
            max_height: 1440,
            max_fps: 120,
            target_resolution: true,
            ..caps()
        };
        let v = negotiate_video(&Default::default(), &c).unwrap();
        assert_eq!((v.width, v.height, v.fps), (2560, 1440, 120));
    }
    #[test]
    fn a_dolby_bitstream_needs_a_surround_session_passthrough_and_no_multichannel_pcm() {
        use AudioCodec::{Ac3, Eac3};
        let pick = |session, clock, pcm, passthrough: &[AudioCodec]| {
            let client = ClientCapabilities {
                audio_channels: pcm,
                audio_passthrough: passthrough.to_vec(),
                ..caps()
            };
            negotiate_audio_bitstream(session, clock, &client)
        };
        let common = CaptureClockMode::Common;
        // Session, clock, receiver PCM channels, passthrough list: the negotiated bitstream.
        assert_eq!(pick(Some(6), common, None, &[Ac3]), Some(Ac3));
        assert_eq!(pick(Some(8), common, None, &[Eac3]), Some(Eac3));
        assert_eq!(pick(Some(6), common, None, &[Eac3, Ac3]), Some(Ac3));
        assert_eq!(pick(Some(6), common, Some(2), &[Ac3]), Some(Ac3));
        // No passthrough, a stereo session, the legacy capture or multichannel PCM: none.
        assert_eq!(pick(Some(6), common, None, &[]), None);
        assert_eq!(pick(None, common, None, &[Ac3]), None);
        assert_eq!(pick(Some(2), common, None, &[Ac3]), None);
        assert_eq!(pick(Some(6), CaptureClockMode::Legacy, None, &[Ac3]), None);
        assert_eq!(pick(Some(6), common, Some(6), &[Ac3, Eac3]), None);
        assert_eq!(pick(Some(8), common, Some(8), &[Ac3]), None);
        // The encoder is fed 5.1 whatever the session layout.
        let client = ClientCapabilities {
            audio_passthrough: vec![Ac3],
            ..caps()
        };
        assert_eq!(
            negotiate_audio_layout(Some(8), Ac3, common, &client),
            mss_audio::AudioLayout::Surround51
        );
        // The decoder list and the wanted codec never name a bitstream, and the list is short.
        assert_eq!(
            negotiate_audio(AudioCodec::Opus, &client).unwrap(),
            AudioCodec::Opus
        );
        for bad in [
            ClientCapabilities {
                audio_codecs: vec![Ac3],
                ..caps()
            },
            ClientCapabilities {
                audio_passthrough: vec![AudioCodec::Opus],
                ..caps()
            },
            ClientCapabilities {
                audio_passthrough: vec![Ac3, Eac3, Ac3],
                ..caps()
            },
        ] {
            assert!(negotiate_audio(AudioCodec::Opus, &bad).is_err());
        }
        // Old peers: the field is absent from the wire unless set, and its names are stable.
        assert!(
            !serde_json::to_string(&caps())
                .unwrap()
                .contains("audio_passthrough")
        );
        assert_eq!(
            serde_json::to_value(&client).unwrap()["audio_passthrough"],
            serde_json::json!(["ac3"])
        );
    }
    #[test]
    fn surround_is_offered_only_to_a_receiver_that_asked_and_falls_back_to_stereo() {
        use mss_audio::AudioLayout::{Stereo, Surround51, Surround71};
        let layout = |session, codec, clock, wanted| {
            let client = ClientCapabilities {
                audio_channels: wanted,
                ..caps()
            };
            negotiate_audio_layout(session, codec, clock, &client)
        };
        let (opus, common) = (AudioCodec::Opus, CaptureClockMode::Common);
        // An old receiver sends no channel count; a stereo session has no surround to give.
        assert_eq!(layout(Some(8), opus, common, None), Stereo);
        assert_eq!(layout(None, opus, common, Some(8)), Stereo);
        assert_eq!(layout(Some(6), opus, common, Some(6)), Surround51);
        assert_eq!(layout(Some(8), opus, common, Some(8)), Surround71);
        // The smaller of the two layouts wins.
        assert_eq!(layout(Some(8), opus, common, Some(6)), Surround51);
        assert_eq!(layout(Some(6), opus, common, Some(8)), Surround51);
        // PCM, the legacy capture and nonsense counts stay stereo.
        assert_eq!(layout(Some(6), AudioCodec::RawPcm, common, Some(6)), Stereo);
        assert_eq!(
            layout(Some(6), opus, CaptureClockMode::Legacy, Some(6)),
            Stereo
        );
        assert_eq!(layout(Some(8), opus, common, Some(4)), Stereo);
        assert_eq!(layout(Some(8), opus, common, Some(2)), Stereo);
        // Old peers: the new fields are absent from the wire unless set.
        let wire = serde_json::to_string(&caps()).unwrap();
        assert!(!wire.contains("audio_channels"));
        let output = HostOutput {
            show_local: false,
            local_audio: false,
            audio_channels: None,
        };
        assert!(
            !serde_json::to_string(&output)
                .unwrap()
                .contains("audio_channels")
        );
        let old: HostOutput =
            serde_json::from_str(r#"{"show_local":true,"local_audio":false}"#).unwrap();
        assert_eq!(
            old.session_config(&HostConfig::default()).audio_channels,
            None
        );
        let wanted = HostOutput {
            audio_channels: Some(6),
            ..old
        };
        assert_eq!(
            wanted.session_config(&HostConfig::default()).audio_channels,
            Some(6)
        );
        let odd = HostOutput {
            audio_channels: Some(3),
            ..old
        };
        assert_eq!(
            odd.session_config(&HostConfig::default()).audio_channels,
            None
        );
    }
    #[test]
    fn audio_codec_preference_wins() {
        let c = ClientCapabilities {
            audio_codec: Some(AudioCodec::RawPcm),
            ..caps()
        };
        assert_eq!(
            negotiate_audio(AudioCodec::Opus, &c).unwrap(),
            AudioCodec::RawPcm
        );
    }
}

pub mod operations;
