//! Host preferences in `<profile>/streaming.ini` (QSettings INI, 0600), legacy-host-contract
//! 2.3: the same keys, defaults, validation and error texts as the daemon. Writing changes
//! only the lines of the keys it owns; unknown keys, sections, comments and order stay as
//! they were.
use crate::host_library::ini::qsettings_list;
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

pub const FILE: &str = "streaming.ini";
const MAX_FILE: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub port: i64,
    pub resolution: String,
    pub fps: i64,
    pub bitrate: i64,
    pub codec: String,
    pub adapter: String,
    pub encoder: String,
    pub audio_codec: String,
    pub local_audio_sink: String,
    pub fec_enabled: bool,
    pub local_audio: bool,
    pub show_local: bool,
    pub disconnect_grace: i64,
    pub host_name: String,
    pub quiet_while_streaming: bool,
    /// `auto` marks media for QoS on LAN routes, `off` (the default) never.
    pub qos: String,
    /// `auto` spreads oversized frames over up to a frame time, `half_frame` caps every frame at half.
    pub keyframe_pacing: String,
    /// `video` reads a manual bitrate as the picture's, `total` as the whole wire budget.
    pub bitrate_meaning: String,
    /// UDP media port; 0 is the QUIC port plus one.
    pub media_port: i64,
    /// `off` sends each UDP datagram on its own, `auto` batches a pacing slot.
    pub udp_batching: String,
    /// `hosting.bind`: empty listens on every address, else an address or interface name.
    pub bind: String,
    /// `off`, `auto` or `realtime` (`hosting.stream_priority`).
    pub stream_priority: String,
    /// Encoder tuning (`hosting.vbv_allowance`, `hosting.min_frame_rate`,
    /// `hosting.nvenc_spatial_aq`, `hosting.nvenc_multipass`), all off by default.
    pub vbv_allowance: i64,
    pub min_frame_rate: bool,
    pub nvenc_spatial_aq: bool,
    pub nvenc_multipass: bool,
    /// `auto` or `off` (`hosting.encoder_probe`).
    pub encoder_probe: String,
    /// `gstreamer` or `direct` (`hosting.nvenc_backend`).
    pub nvenc_backend: String,
    /// `auto` or `off` (`hosting.nvenc_split_frame`).
    pub nvenc_split_frame: String,
    /// Hold a sleep and idle lock while streaming (`hosting.keep_awake`).
    pub keep_awake: bool,
    /// Most Mbps any device may stream; 0 is no limit (`hosting.max_bitrate`).
    pub max_bitrate: i64,
    /// `none`, `1080p`, `1440p` or `2160p` (`hosting.max_resolution`).
    pub max_resolution: String,
    /// Other devices may install or remove games here (`hosting.remote_install`, `hosting.remote_uninstall`).
    pub remote_install: bool,
    pub remote_uninstall: bool,
    /// `quiet`, `normal` or `detailed` (`hosting.log_level`).
    pub log_level: String,
    /// Ask the router to map the QUIC and media ports (`hosting.internet_play`).
    pub internet_play: bool,
    /// An IP address paired devices reach this host at from outside
    /// (`hosting.public_address`); empty learns it from the router.
    pub public_address: String,
    /// Stored, not editable through control.
    pub backend: String,
    pub controller_audio: bool,
    pub controller_audio_port: i64,
    /// The owner's hosting on/off switch. Stored, not editable through `set-preferences`.
    pub hosting_enabled: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            port: 48189,
            resolution: "Native".into(),
            fps: 60,
            bitrate: 30,
            codec: "HEVC".into(),
            adapter: String::new(),
            encoder: "auto".into(),
            audio_codec: "opus".into(),
            local_audio_sink: String::new(),
            fec_enabled: false,
            local_audio: false,
            show_local: false,
            disconnect_grace: 20,
            host_name: String::new(),
            quiet_while_streaming: true,
            qos: "off".into(),
            keyframe_pacing: "auto".into(),
            bitrate_meaning: "video".into(),
            media_port: 0,
            udp_batching: "off".into(),
            bind: String::new(),
            stream_priority: "auto".into(),
            vbv_allowance: 0,
            min_frame_rate: false,
            nvenc_spatial_aq: false,
            nvenc_multipass: false,
            encoder_probe: "auto".into(),
            nvenc_backend: "gstreamer".into(),
            nvenc_split_frame: "auto".into(),
            keep_awake: true,
            max_bitrate: 0,
            max_resolution: "none".into(),
            remote_install: true,
            remote_uninstall: true,
            log_level: "normal".into(),
            internet_play: false,
            public_address: String::new(),
            backend: String::new(),
            controller_audio: false,
            controller_audio_port: 0,
            hosting_enabled: true,
        }
    }
}

/// `(section, key)` of each stored value, in the daemon's write order.
const KEYS: [(&str, &str); 41] = [
    ("host", "backend"),
    ("quality", "encoder"),
    ("audio", "codec"),
    ("audio", "local_sink"),
    ("quality", "fec"),
    ("host", "port"),
    ("quality", "resolution"),
    ("quality", "fps"),
    ("quality", "bitrate"),
    ("quality", "codec"),
    ("quality", "adapter"),
    ("audio", "local_monitor"),
    ("display", "show_local"),
    ("controller_audio", "enabled"),
    ("controller_audio", "port"),
    ("host", "disconnect_grace"),
    ("host", "name"),
    ("host", "hosting_enabled"),
    ("host", "quiet_while_streaming"),
    ("host", "qos"),
    ("host", "keyframe_pacing"),
    ("host", "media_port"),
    ("host", "stream_priority"),
    ("quality", "vbv_allowance"),
    ("quality", "min_frame_rate"),
    ("quality", "nvenc_spatial_aq"),
    ("quality", "nvenc_multipass"),
    ("quality", "encoder_probe"),
    ("quality", "nvenc_backend"),
    ("quality", "nvenc_split_frame"),
    ("host", "keep_awake"),
    ("host", "log_level"),
    ("host", "bitrate_meaning"),
    ("host", "udp_batching"),
    ("host", "internet_play"),
    ("host", "public_address"),
    ("host", "bind"),
    ("quality", "max_bitrate"),
    ("quality", "max_resolution"),
    ("host", "remote_install"),
    ("host", "remote_uninstall"),
];

impl Preferences {
    /// The daemon's checks and messages; `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if !(1024..=65535).contains(&self.port) {
            return Some("QUIC port must be between 1024 and 65535.");
        }
        if ![30, 60, 90, 120].contains(&self.fps) {
            return Some("Frame rate must be 30, 60, 90 or 120 FPS.");
        }
        if !(1..=360).contains(&self.bitrate) {
            return Some("Bitrate must be between 1 and 360 Mbps.");
        }
        if !["Native", "1080p", "1440p"].contains(&self.resolution.as_str()) {
            return Some("Choose Native, 1080p or 1440p capture.");
        }
        if !["HEVC", "H264", "AV1"].contains(&self.codec.as_str()) {
            return Some("Choose HEVC, H264 or AV1.");
        }
        if !["auto", "nvenc", "vaapi", "qsv", "amf", "vulkan", "software"]
            .contains(&self.encoder.as_str())
        {
            return Some("Choose an available native encoder.");
        }
        if !["opus", "raw_pcm"].contains(&self.audio_codec.as_str()) {
            return Some("Choose Opus or PCM audio.");
        }
        if !["auto", "off"].contains(&self.qos.as_str()) {
            return Some("Choose Auto or Off for network priority marking.");
        }
        if !["auto", "half_frame"].contains(&self.keyframe_pacing.as_str()) {
            return Some("Choose Auto or Half a frame for large frame pacing.");
        }
        if !["off", "auto"].contains(&self.udp_batching.as_str()) {
            return Some("Choose Off or Auto for batched sends.");
        }
        if !["video", "total"].contains(&self.bitrate_meaning.as_str()) {
            return Some("Choose Video or Total on the wire for the bitrate.");
        }
        if self.media_port != 0
            && (!(1024..=65535).contains(&self.media_port) || self.media_port == self.port)
        {
            return Some(
                "UDP media port must be between 1024 and 65535 and differ from the QUIC port.",
            );
        }
        if !self.bind.is_empty() && super::listen::parse(&self.bind).is_none() {
            return Some("Listen on must be empty, an address or an interface name.");
        }
        if !["off", "auto", "realtime"].contains(&self.stream_priority.as_str()) {
            return Some("Choose Off, Automatic or realtime Gamescope.");
        }
        if !["off", "auto"].contains(&self.encoder_probe.as_str()) {
            return Some("Choose Automatic or Off for the encoder probe.");
        }
        if !["gstreamer", "direct"].contains(&self.nvenc_backend.as_str()) {
            return Some("Choose GStreamer or Direct for the NVENC encoder.");
        }
        if !["off", "auto"].contains(&self.nvenc_split_frame.as_str()) {
            return Some("Choose Automatic or Off for NVENC split-frame encoding.");
        }
        if !(0..=360).contains(&self.max_bitrate) {
            return Some("Maximum bitrate must be between 0 and 360 Mbps.");
        }
        if !["none", "1080p", "1440p", "2160p"].contains(&self.max_resolution.as_str()) {
            return Some("Choose no limit, 1080p, 1440p or 4K for the maximum resolution.");
        }
        if ![0, 25, 50, 100].contains(&self.vbv_allowance) {
            return Some("Rate buffer allowance must be 0, 25, 50 or 100 percent.");
        }
        if !self.public_address.is_empty()
            && self.public_address.parse::<std::net::IpAddr>().is_err()
        {
            return Some("Public address must be an IP address.");
        }
        if !(0..=600).contains(&self.disconnect_grace) {
            return Some("Close game after disconnect must be between 0 and 600 seconds.");
        }
        let name = self.host_name.trim();
        if !name.is_empty() {
            if name.encode_utf16().count() > 40 {
                return Some("Host name must be 1-40 characters.");
            }
            if name.contains(['\n', '\r', '=']) {
                return Some("Host name cannot contain line breaks or '='.");
            }
        }
        if mygs_library::log::Level::parse(&self.log_level).is_none() {
            return Some("Choose quiet, normal or detailed logs.");
        }
        if self.backend.contains(['\n', '\r']) || self.adapter.contains(['\n', '\r']) {
            return Some("Settings cannot contain line breaks.");
        }
        None
    }

    /// The `get-preferences` reply: the editable fields.
    pub fn to_json(&self) -> Value {
        json!({
            "port": self.port,
            "resolution": self.resolution,
            "fps": self.fps,
            "bitrate": self.bitrate,
            "codec": self.codec,
            "adapter": self.adapter,
            "encoder": self.encoder,
            "audio_codec": self.audio_codec,
            "local_audio_sink": self.local_audio_sink,
            "fec_enabled": self.fec_enabled,
            "local_audio": self.local_audio,
            "show_local": self.show_local,
            "disconnect_grace": self.disconnect_grace,
            "host_name": self.host_name,
            "quiet_while_streaming": self.quiet_while_streaming,
            "qos": self.qos,
            "keyframe_pacing": self.keyframe_pacing,
            "bitrate_meaning": self.bitrate_meaning,
            "media_port": self.effective_media_port(),
            "udp_batching": self.udp_batching,
            "stream_priority": self.stream_priority,
            "vbv_allowance": self.vbv_allowance,
            "min_frame_rate": self.min_frame_rate,
            "nvenc_spatial_aq": self.nvenc_spatial_aq,
            "nvenc_multipass": self.nvenc_multipass,
            "encoder_probe": self.encoder_probe,
            "nvenc_backend": self.nvenc_backend,
            "nvenc_split_frame": self.nvenc_split_frame,
            "keep_awake": self.keep_awake,
            "log_level": self.log_level,
            "internet_play": self.internet_play,
            "public_address": self.public_address,
            "bind": self.bind,
            "max_bitrate": self.max_bitrate,
            "max_resolution": self.max_resolution,
            "remote_install": self.remote_install,
            "remote_uninstall": self.remote_uninstall,
        })
    }

    /// Apply a `set-preferences` patch (unknown keys, including `type`, are ignored, as the
    /// daemon did). A present key of the wrong JSON type fails the whole patch.
    pub fn patched(&self, patch: &Map<String, Value>) -> Result<Self, &'static str> {
        const BAD: &str = "Invalid preference type.";
        let mut next = self.clone();
        fn number(v: &Value) -> Option<i64> {
            // QJsonValue::toInt: an integral double in int range, else 0.
            let f = v.as_f64()?;
            Some(
                if f.fract() == 0.0 && f >= i32::MIN as f64 && f <= i32::MAX as f64 {
                    f as i64
                } else {
                    0
                },
            )
        }
        for (key, value) in patch {
            match key.as_str() {
                "port" => next.port = number(value).ok_or(BAD)?,
                "fps" => next.fps = number(value).ok_or(BAD)?,
                "bitrate" => next.bitrate = number(value).ok_or(BAD)?,
                "disconnect_grace" => next.disconnect_grace = number(value).ok_or(BAD)?,
                "media_port" => next.media_port = number(value).ok_or(BAD)?,
                "max_bitrate" => next.max_bitrate = number(value).ok_or(BAD)?,
                "vbv_allowance" => next.vbv_allowance = number(value).ok_or(BAD)?,
                "min_frame_rate" => next.min_frame_rate = value.as_bool().ok_or(BAD)?,
                "nvenc_spatial_aq" => next.nvenc_spatial_aq = value.as_bool().ok_or(BAD)?,
                "nvenc_multipass" => next.nvenc_multipass = value.as_bool().ok_or(BAD)?,
                "resolution" | "codec" | "adapter" | "audio_codec" | "encoder"
                | "local_audio_sink" | "host_name" | "stream_priority" | "encoder_probe"
                | "nvenc_backend" | "nvenc_split_frame" | "qos" | "keyframe_pacing"
                | "log_level" | "bitrate_meaning" | "udp_batching" | "bind" | "max_resolution" => {
                    let text = value.as_str().ok_or(BAD)?.to_owned();
                    match key.as_str() {
                        "resolution" => next.resolution = text,
                        "codec" => next.codec = text,
                        "adapter" => next.adapter = text,
                        "audio_codec" => next.audio_codec = text,
                        "encoder" => next.encoder = text,
                        "local_audio_sink" => next.local_audio_sink = text,
                        "qos" => next.qos = text,
                        "keyframe_pacing" => next.keyframe_pacing = text,
                        "bitrate_meaning" => next.bitrate_meaning = text,
                        "udp_batching" => next.udp_batching = text,
                        "stream_priority" => next.stream_priority = text,
                        "encoder_probe" => next.encoder_probe = text,
                        "nvenc_backend" => next.nvenc_backend = text,
                        "nvenc_split_frame" => next.nvenc_split_frame = text,
                        "log_level" => next.log_level = text,
                        "bind" => next.bind = text.trim().to_owned(),
                        "max_resolution" => next.max_resolution = text,
                        _ => next.host_name = text,
                    }
                }
                "fec_enabled" => next.fec_enabled = value.as_bool().ok_or(BAD)?,
                "local_audio" => next.local_audio = value.as_bool().ok_or(BAD)?,
                "quiet_while_streaming" => {
                    next.quiet_while_streaming = value.as_bool().ok_or(BAD)?
                }
                "show_local" => next.show_local = value.as_bool().ok_or(BAD)?,
                "keep_awake" => next.keep_awake = value.as_bool().ok_or(BAD)?,
                "remote_install" => next.remote_install = value.as_bool().ok_or(BAD)?,
                "remote_uninstall" => next.remote_uninstall = value.as_bool().ok_or(BAD)?,
                "internet_play" => next.internet_play = value.as_bool().ok_or(BAD)?,
                "public_address" => {
                    next.public_address = value.as_str().ok_or(BAD)?.trim().to_owned()
                }
                _ => {}
            }
        }
        Ok(next)
    }

    /// The daemon's `Same`: the editable fields.
    pub fn same(&self, other: &Self) -> bool {
        self.to_json() == other.to_json()
    }

    /// The UDP media port the host binds: the stored one, else the QUIC port plus one.
    pub fn effective_media_port(&self) -> i64 {
        if self.media_port == 0 {
            self.port + 1
        } else {
            self.media_port
        }
    }

    /// `host_name` trimmed, else this machine's host name (at most 40 characters).
    pub fn effective_host_name(&self) -> String {
        let name = self.host_name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        self.machine_name_or_default(Path::new("/etc/machine-info"))
    }

    pub fn machine_name_or_default(&self, machine_info: &Path) -> String {
        mygs_library::machine_name::machine_name(machine_info)
            .unwrap_or_else(|| "MyGS".to_owned())
            .chars()
            .take(40)
            .collect()
    }

    /// Read `path`; a missing file gives the defaults. Values parse as QSettings does
    /// (`toInt` of junk is 0, `toBool` is false only for empty, `0` and `false`).
    pub fn read(path: &Path) -> Result<Self> {
        let text = match read_text(path)? {
            Some(text) => text,
            None => return Ok(Self::default()),
        };
        Ok(Self::parse(&text))
    }

    pub fn parse(text: &str) -> Self {
        let ini = Ini::parse(text);
        let d = Self::default();
        let s = |section, key, default: &str| {
            ini.get(section, key).unwrap_or_else(|| default.to_owned())
        };
        let i = |section, key, default: i64| {
            ini.get(section, key)
                .map(|v| v.trim().parse::<i64>().unwrap_or(0))
                .unwrap_or(default)
        };
        let b = |section, key| {
            ini.get(section, key).is_some_and(|v| {
                !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false")
            })
        };
        Self {
            audio_codec: s("audio", "codec", &d.audio_codec),
            backend: s("host", "backend", &d.backend),
            encoder: s("quality", "encoder", &d.encoder),
            local_audio_sink: s("audio", "local_sink", ""),
            fec_enabled: b("quality", "fec"),
            port: i("host", "port", d.port),
            resolution: s("quality", "resolution", &d.resolution),
            fps: i("quality", "fps", d.fps),
            bitrate: i("quality", "bitrate", d.bitrate),
            codec: s("quality", "codec", &d.codec),
            adapter: s("quality", "adapter", ""),
            local_audio: b("audio", "local_monitor"),
            show_local: b("display", "show_local"),
            controller_audio: b("controller_audio", "enabled"),
            controller_audio_port: i("controller_audio", "port", 0),
            disconnect_grace: i("host", "disconnect_grace", d.disconnect_grace),
            host_name: s("host", "name", ""),
            qos: s("host", "qos", &d.qos),
            keyframe_pacing: s("host", "keyframe_pacing", &d.keyframe_pacing),
            bitrate_meaning: s("host", "bitrate_meaning", &d.bitrate_meaning),
            media_port: i("host", "media_port", 0),
            udp_batching: s("host", "udp_batching", &d.udp_batching),
            bind: s("host", "bind", "").trim().to_owned(),
            max_bitrate: i("quality", "max_bitrate", 0),
            max_resolution: s("quality", "max_resolution", &d.max_resolution),
            stream_priority: s("host", "stream_priority", &d.stream_priority),
            vbv_allowance: i("quality", "vbv_allowance", d.vbv_allowance),
            min_frame_rate: b("quality", "min_frame_rate"),
            nvenc_spatial_aq: b("quality", "nvenc_spatial_aq"),
            nvenc_multipass: b("quality", "nvenc_multipass"),
            encoder_probe: s("quality", "encoder_probe", &d.encoder_probe),
            nvenc_backend: s("quality", "nvenc_backend", &d.nvenc_backend),
            nvenc_split_frame: s("quality", "nvenc_split_frame", &d.nvenc_split_frame),
            quiet_while_streaming: ini
                .get("host", "quiet_while_streaming")
                .is_none_or(|v| strict_switch(&v)),
            hosting_enabled: ini.get("host", "hosting_enabled").is_none_or(|v| {
                !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false")
            }),
            keep_awake: ini
                .get("host", "keep_awake")
                .is_none_or(|v| strict_switch(&v)),
            remote_install: ini
                .get("host", "remote_install")
                .is_none_or(|v| strict_switch(&v)),
            remote_uninstall: ini
                .get("host", "remote_uninstall")
                .is_none_or(|v| strict_switch(&v)),
            // A hand-edited unknown level reads as normal rather than blocking every save.
            log_level: ini
                .get("host", "log_level")
                .map(|v| v.trim().to_owned())
                .filter(|v| mygs_library::log::Level::parse(v).is_some())
                .unwrap_or(d.log_level),
            internet_play: b("host", "internet_play"),
            public_address: s("host", "public_address", ""),
        }
    }

    fn values(&self) -> [String; 41] {
        let b = |v: bool| if v { "true" } else { "false" }.to_owned();
        [
            self.backend.clone(),
            self.encoder.clone(),
            self.audio_codec.clone(),
            self.local_audio_sink.clone(),
            b(self.fec_enabled),
            self.port.to_string(),
            self.resolution.clone(),
            self.fps.to_string(),
            self.bitrate.to_string(),
            self.codec.clone(),
            self.adapter.clone(),
            b(self.local_audio),
            b(self.show_local),
            b(self.controller_audio),
            self.controller_audio_port.to_string(),
            self.disconnect_grace.to_string(),
            self.host_name.clone(),
            b(self.hosting_enabled),
            b(self.quiet_while_streaming),
            self.qos.clone(),
            self.keyframe_pacing.clone(),
            self.media_port.to_string(),
            self.stream_priority.clone(),
            self.vbv_allowance.to_string(),
            b(self.min_frame_rate),
            b(self.nvenc_spatial_aq),
            b(self.nvenc_multipass),
            self.encoder_probe.clone(),
            self.nvenc_backend.clone(),
            self.nvenc_split_frame.clone(),
            b(self.keep_awake),
            self.log_level.clone(),
            self.bitrate_meaning.clone(),
            self.udp_batching.clone(),
            b(self.internet_play),
            self.public_address.clone(),
            self.bind.clone(),
            self.max_bitrate.to_string(),
            self.max_resolution.clone(),
            b(self.remote_install),
            b(self.remote_uninstall),
        ]
    }

    /// The file text with this object's values written into `old`.
    pub fn render(&self, old: &str) -> String {
        let mut ini = Ini::parse(old);
        let values = self.values();
        for ((section, key), value) in KEYS.iter().zip(values.iter()) {
            // An unchanged value keeps its exact original spelling.
            let current = ini.get(section, key);
            if current.as_deref() == Some(value.as_str()) {
                continue;
            }
            // The default stays out of files that never had the key.
            let default = match *key {
                "hosting_enabled"
                | "quiet_while_streaming"
                | "keep_awake"
                | "remote_install"
                | "remote_uninstall" => "true",
                "keyframe_pacing" | "stream_priority" | "encoder_probe" | "nvenc_split_frame" => {
                    "auto"
                }
                "media_port" | "vbv_allowance" | "max_bitrate" => "0",
                "max_resolution" => "none",
                "nvenc_backend" => "gstreamer",
                "log_level" => "normal",
                "bitrate_meaning" => "video",
                "qos" | "udp_batching" => "off",
                "min_frame_rate" | "nvenc_spatial_aq" | "nvenc_multipass" | "internet_play" => {
                    "false"
                }
                _ => "",
            };
            let unset = (*key == "public_address" || *key == "bind") && value.is_empty();
            if current.is_none() && (unset || !default.is_empty() && value == default) {
                continue;
            }
            ini.set(section, key, &encode(value));
        }
        ini.render()
    }

    /// Write `path` atomically (temp file, fsync, rename), mode 0600.
    pub fn write(&self, path: &Path) -> Result<()> {
        let old = read_text(path)?.unwrap_or_default();
        let text = self.render(&old);
        let dir = path.parent().context("preferences path has no folder")?;
        // A unique 0600 temp file per write in the same folder; removed on failure.
        let result = (|| {
            let mut f = tempfile::Builder::new()
                .prefix(&format!(".{FILE}."))
                .suffix(".tmp")
                .permissions(std::fs::Permissions::from_mode(0o600))
                .tempfile_in(dir)?;
            f.write_all(text.as_bytes())?;
            f.as_file().sync_all()?;
            f.persist(path).map_err(|e| e.error)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok::<_, std::io::Error>(())
        })();
        result.context("Cannot save streaming preferences.")
    }
}

fn read_text(path: &Path) -> Result<Option<String>> {
    use std::io::Read;
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(f) => {
            let mut bytes = Vec::new();
            f.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
            anyhow::ensure!(
                bytes.len() as u64 <= MAX_FILE,
                "{} is too large",
                path.display()
            );
            Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// QSettings spelling of a string value: quoted when it carries list or comment characters
/// or edge spaces, backslash and quote escaped; `@` doubled at the start.
fn encode(value: &str) -> String {
    let mut out = String::new();
    let value = if value.starts_with('@') {
        format!("@{value}")
    } else {
        value.to_owned()
    };
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    let quote =
        value.contains([',', ';', '=', '#', '"']) || value.starts_with(' ') || value.ends_with(' ');
    if quote { format!("\"{out}\"") } else { out }
}

/// Line-preserving INI document: `set` rewrites one line or adds one.
struct Ini {
    lines: Vec<String>,
    trailing_newline: bool,
}

impl Ini {
    fn parse(text: &str) -> Self {
        Self {
            lines: text.lines().map(str::to_owned).collect(),
            trailing_newline: text.is_empty() || text.ends_with('\n'),
        }
    }

    /// `(line index, section)` of each key line.
    fn find(&self, section: &str, key: &str) -> Option<usize> {
        let mut current = String::new();
        for (i, line) in self.lines.iter().enumerate() {
            let t = line.trim();
            if t.starts_with(';') || t.starts_with('#') {
                continue;
            }
            if let Some(name) = t.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                current = name.to_owned();
                continue;
            }
            if current == section && t.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
                return Some(i);
            }
        }
        None
    }

    /// Decoded string value. A list of more than one item reads as empty (`QVariant::toString`).
    fn get(&self, section: &str, key: &str) -> Option<String> {
        let line = &self.lines[self.find(section, key)?];
        let raw = line.split_once('=').map(|(_, v)| v.trim()).unwrap_or("");
        let raw = raw
            .strip_prefix("@@")
            .map(|r| format!("@{r}"))
            .unwrap_or_else(|| raw.to_owned());
        match qsettings_list(&raw).as_slice() {
            [] => Some(String::new()),
            [one] => Some(one.clone()),
            _ => Some(String::new()),
        }
    }

    fn set(&mut self, section: &str, key: &str, encoded: &str) {
        let line = format!("{key}={encoded}");
        if let Some(i) = self.find(section, key) {
            self.lines[i] = line;
            return;
        }
        // Find the section; insert before the first later key (QSettings keeps keys sorted)
        // or after its last key line.
        let header = format!("[{section}]");
        let Some(start) = self.lines.iter().position(|l| l.trim() == header) else {
            if self.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                self.lines.push(String::new());
            }
            self.lines.push(header);
            self.lines.push(line);
            return;
        };
        let mut at = start + 1;
        let mut i = start + 1;
        while i < self.lines.len() && !self.lines[i].trim().starts_with('[') {
            if let Some((k, _)) = self.lines[i].split_once('=') {
                if k.trim() > key {
                    at = i;
                    break;
                }
                at = i + 1;
            }
            i += 1;
        }
        self.lines.insert(at, line);
    }

    fn render(&self) -> String {
        let mut text = self.lines.join("\n");
        if self.trailing_newline && !self.lines.is_empty() {
            text.push('\n');
        }
        text
    }
}

/// A stored `[host]` switch. Only `true` or `1` turn it on; `false`, `0`, an empty value and
/// anything unreadable (`off`, `no`, a typo) mean off. A missing key is the default, on.
fn strict_switch(value: &str) -> bool {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => true,
        "false" | "0" | "" => false,
        _ => {
            static WARNED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                mygs_library::log::line(
                    "host",
                    "streaming.ini: a [host] switch is not true or false; it is off",
                );
            }
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These are no longer preferences. A file an older build wrote
    /// still reads, keeps its lines, and an older app's patch of them changes nothing.
    #[test]
    fn removed_preferences_in_an_older_file_are_ignored_and_kept() {
        let old = "[host]\nport=48189\nmax_viewers=3\nclipboard_sync=true\nmicrophone=true\nusb_forwarding=true\ndesktop_streaming=true\n";
        let parsed = Preferences::parse(old);
        assert_eq!(parsed.problem(), None);
        let kept = |text: &str| old.lines().skip(1).all(|line| text.contains(line));
        assert!(kept(&parsed.render(old)));
        let shown = parsed.to_json();
        for key in [
            "max_viewers",
            "clipboard_sync",
            "microphone",
            "usb_forwarding",
            "desktop_streaming",
        ] {
            assert!(shown.get(key).is_none(), "{key}");
            let patch = json!({ key: true });
            let patched = parsed.patched(patch.as_object().unwrap()).unwrap();
            assert_eq!(patched.render(old), parsed.render(old), "{key}");
        }
    }

    #[test]
    fn empty_host_name_follows_the_machine_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let info = dir.path().join("machine-info");
        std::fs::write(&info, "PRETTY_HOSTNAME=\"Den Laptop\"\n").unwrap();
        let mut p = Preferences::default();
        assert_eq!(p.machine_name_or_default(&info), "Den Laptop");
        p.host_name = " Desk ".into();
        assert_eq!(p.effective_host_name(), "Desk");
    }

    #[test]
    fn stream_priority_defaults_to_auto_and_is_written_only_when_changed() {
        let auto = Preferences::default();
        assert_eq!(auto.stream_priority, "auto");
        assert!(!auto.render("").contains("stream_priority"));
        let patch = json!({"stream_priority": "off"});
        let off = auto.patched(patch.as_object().unwrap()).unwrap();
        assert!(off.problem().is_none());
        assert_eq!(Preferences::parse(&off.render("")).stream_priority, "off");
        let bad = Preferences {
            stream_priority: "max".into(),
            ..auto
        };
        assert!(bad.problem().is_some());
    }

    #[test]
    fn encoder_probe_defaults_to_auto_and_off_reaches_the_host_config() {
        let auto = Preferences::default();
        assert!(!auto.render("").contains("encoder_probe"));
        let patch = json!({"encoder_probe": "off"});
        let off = auto.patched(patch.as_object().unwrap()).unwrap();
        assert!(off.problem().is_none());
        assert_eq!(Preferences::parse(&off.render("")).encoder_probe, "off");
        let bad = Preferences {
            encoder_probe: "always".into(),
            ..off
        };
        assert!(bad.problem().is_some());
    }

    #[test]
    fn host_limits_default_to_no_limit_and_stay_out_of_the_file() {
        let default = Preferences::default();
        let text = default.render("");
        assert!(!text.contains("max_bitrate") && !text.contains("max_resolution"));
        let patch = json!({"max_bitrate": 30, "max_resolution": "1080p"});
        let limited = default.patched(patch.as_object().unwrap()).unwrap();
        assert!(limited.problem().is_none());
        assert_eq!(Preferences::parse(&limited.render("")), limited);
        for bad in [
            json!({"max_bitrate": 400}),
            json!({"max_bitrate": -1}),
            json!({"max_resolution": "8k"}),
        ] {
            assert!(
                default
                    .patched(bad.as_object().unwrap())
                    .unwrap()
                    .problem()
                    .is_some()
            );
        }
    }

    #[test]
    fn the_nvenc_backend_defaults_to_gstreamer_and_split_frame_to_automatic() {
        let default = Preferences::default();
        let text = default.render("");
        assert!(!text.contains("nvenc_backend") && !text.contains("nvenc_split_frame"));
        let patch = json!({"nvenc_backend": "direct", "nvenc_split_frame": "off"});
        let direct = default.patched(patch.as_object().unwrap()).unwrap();
        assert!(direct.problem().is_none());
        assert_eq!(Preferences::parse(&direct.render("")), direct);
        for bad in [
            Preferences {
                nvenc_backend: "sdk".into(),
                ..direct.clone()
            },
            Preferences {
                nvenc_split_frame: "on".into(),
                ..direct.clone()
            },
        ] {
            assert!(bad.problem().is_some());
        }
    }

    #[test]
    fn encoder_tuning_is_off_by_default_and_written_only_when_changed() {
        let off = Preferences::default();
        let text = off.render("");
        for key in [
            "vbv_allowance",
            "min_frame_rate",
            "nvenc_spatial_aq",
            "nvenc_multipass",
        ] {
            assert!(!text.contains(key), "{key}");
        }
        let patch = json!({"vbv_allowance": 50, "min_frame_rate": true,
            "nvenc_spatial_aq": true, "nvenc_multipass": true});
        let on = off.patched(patch.as_object().unwrap()).unwrap();
        assert!(on.problem().is_none());
        assert_eq!(Preferences::parse(&on.render("")), on);
        let bad = Preferences {
            vbv_allowance: 30,
            ..on
        };
        assert!(bad.problem().is_some());
    }

    #[test]
    fn render_keeps_unknown_lines_and_adds_missing_keys_in_order() {
        let old = "; comment\n[General]\nfoo=bar\n\n[host]\nbackend=/x/myhost\nport=49188\nzz=keep\n\n[quality]\ncodec=HEVC\n";
        let mut p = Preferences::parse(old);
        assert_eq!(p.port, 49188);
        assert_eq!(
            p.render(old).lines().take(3).collect::<Vec<_>>(),
            ["; comment", "[General]", "foo=bar"]
        );
        p.port = 50000;
        p.host_name = "a, b".into();
        let text = p.render(old);
        assert!(
            text.contains("\nport=50000\n") && text.contains("\nzz=keep\n"),
            "{text}"
        );
        assert!(text.contains("name=\"a, b\""), "{text}");
        // `disconnect_grace` sorts before `name` and `port`.
        let host: Vec<&str> = text
            .split("[host]\n")
            .nth(1)
            .unwrap()
            .lines()
            .take_while(|l| !l.is_empty())
            .collect();
        assert_eq!(
            host,
            [
                "backend=/x/myhost",
                "disconnect_grace=20",
                "name=\"a, b\"",
                "port=50000",
                "zz=keep"
            ]
        );
        assert_eq!(Preferences::parse(&text), p);
        // Rendering again changes nothing.
        assert_eq!(p.render(&text), text);
    }

    #[test]
    fn hosting_enabled_defaults_on_and_round_trips() {
        let p = Preferences::default();
        assert!(p.hosting_enabled);
        // The default is not written into a file that lacks the key.
        assert!(!p.render("").contains("hosting_enabled"));
        assert!(Preferences::parse("[host]\nport=49188\n").hosting_enabled);
        let off = Preferences {
            hosting_enabled: false,
            ..Default::default()
        };
        let text = off.render("[host]\nport=49188\n");
        assert!(text.contains("\nhosting_enabled=false\n"), "{text}");
        assert!(!Preferences::parse(&text).hosting_enabled);
        // Turning it back on writes the key, and a patch cannot change it.
        let on = Preferences::parse(&text);
        let on = Preferences {
            hosting_enabled: true,
            ..on
        };
        assert!(on.render(&text).contains("\nhosting_enabled=true\n"));
        let patch = json!({"hosting_enabled": true});
        assert!(
            !off.patched(patch.as_object().unwrap())
                .unwrap()
                .hosting_enabled
        );
        assert!(off.to_json().get("hosting_enabled").is_none());
    }

    #[test]
    fn qsettings_values() {
        let p = Preferences::parse(
            "[host]\nport=abc\nname=\"x\\\"y\"\n[quality]\nfec=1\n[audio]\nlocal_monitor=false\n",
        );
        assert_eq!(
            (p.port, p.host_name.as_str(), p.fec_enabled, p.local_audio),
            (0, "x\"y", true, false)
        );
        let at = Preferences {
            host_name: "@home".into(),
            ..Default::default()
        };
        assert_eq!(Preferences::parse(&at.render("")).host_name, "@home");
    }

    #[test]
    fn a_strict_switch_defaults_on_and_reads_only_true_or_1_as_on() {
        assert!(Preferences::parse("").keep_awake);
        for on in ["true", "1", " TRUE "] {
            assert!(
                Preferences::parse(&format!("[host]\nkeep_awake={on}\n")).keep_awake,
                "{on}"
            );
        }
        for off in ["false", "0", "", "off", "no", "yes", "ture", "2"] {
            assert!(
                !Preferences::parse(&format!("[host]\nkeep_awake={off}\n")).keep_awake,
                "{off}"
            );
        }
    }

    #[test]
    fn patch_types_and_validation() {
        let p = Preferences::default();
        let patch = |v: Value| p.patched(v.as_object().unwrap());
        assert_eq!(
            patch(json!({"port": "1"})).unwrap_err(),
            "Invalid preference type."
        );
        assert_eq!(
            patch(json!({"fec_enabled": 1})).unwrap_err(),
            "Invalid preference type."
        );
        assert_eq!(patch(json!({"port": 2.5})).unwrap().port, 0);
        let checks = [
            (
                json!({"port": 80}),
                "QUIC port must be between 1024 and 65535.",
            ),
            (
                json!({"fps": 75}),
                "Frame rate must be 30, 60, 90 or 120 FPS.",
            ),
            (
                json!({"bitrate": 0}),
                "Bitrate must be between 1 and 360 Mbps.",
            ),
            (
                json!({"resolution": "4k"}),
                "Choose Native, 1080p or 1440p capture.",
            ),
            (json!({"codec": "VP9"}), "Choose HEVC, H264 or AV1."),
            (
                json!({"encoder": "videotoolbox"}),
                "Choose an available native encoder.",
            ),
            (json!({"audio_codec": "aac"}), "Choose Opus or PCM audio."),
            (
                json!({"disconnect_grace": 601}),
                "Close game after disconnect must be between 0 and 600 seconds.",
            ),
            (
                json!({"host_name": "x".repeat(41)}),
                "Host name must be 1-40 characters.",
            ),
            (
                json!({"host_name": "a=b"}),
                "Host name cannot contain line breaks or '='.",
            ),
            (
                json!({"adapter": "a\nb"}),
                "Settings cannot contain line breaks.",
            ),
        ];
        for (v, message) in checks {
            assert_eq!(patch(v.clone()).unwrap().problem(), Some(message), "{v}");
        }
        for encoder in ["qsv", "amf", "vulkan"] {
            assert_eq!(patch(json!({"encoder": encoder})).unwrap().problem(), None);
        }
        assert_eq!(
            patch(json!({"host_name": "  ", "type": "set-preferences"}))
                .unwrap()
                .problem(),
            None
        );
    }
}

#[cfg(test)]
mod quiet_tests {
    use super::*;

    #[test]
    fn quiet_mode_defaults_on_and_off_is_preserved() {
        let original = Preferences::parse("[host]\nport=48189\n");
        assert!(original.quiet_while_streaming);
        let patch = json!({"quiet_while_streaming":false});
        let off = original.patched(patch.as_object().unwrap()).unwrap();
        let rendered = off.render("[host]\nport=48189\n");
        assert!(!Preferences::parse(&rendered).quiet_while_streaming);
    }

    #[test]
    fn qos_defaults_to_off_auto_is_stored_and_junk_is_refused() {
        let original = Preferences::parse("[host]\nport=48189\n");
        assert_eq!(original.qos, "off");
        assert!(!original.render("[host]\nport=48189\n").contains("qos"));
        let auto = original
            .patched(json!({"qos":"auto"}).as_object().unwrap())
            .unwrap();
        assert_eq!(Preferences::parse(&auto.render("")).qos, "auto");
        let junk = original
            .patched(json!({"qos":"always"}).as_object().unwrap())
            .unwrap();
        assert!(junk.problem().is_some());
    }

    #[test]
    fn internet_play_defaults_to_off_is_stored_and_a_public_address_must_be_an_ip() {
        let original = Preferences::parse("[host]\nport=48189\n");
        assert!(!original.internet_play && original.public_address.is_empty());
        assert!(
            !original
                .render("[host]\nport=48189\n")
                .contains("internet_play")
        );
        let on = original
            .patched(
                json!({"internet_play":true,"public_address":" 203.0.113.7 "})
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
        assert!(on.problem().is_none());
        let read = Preferences::parse(&on.render(""));
        assert!(read.internet_play);
        assert_eq!(read.public_address, "203.0.113.7");
        let bad = original
            .patched(json!({"public_address":"example.com"}).as_object().unwrap())
            .unwrap();
        assert!(bad.problem().is_some());
    }

    #[test]
    fn udp_batching_defaults_to_off_auto_is_stored_and_junk_is_refused() {
        let original = Preferences::parse("[host]\nport=48189\n");
        assert_eq!(original.udp_batching, "off");
        assert!(
            !original
                .render("[host]\nport=48189\n")
                .contains("udp_batching")
        );
        let auto = original
            .patched(json!({"udp_batching":"auto"}).as_object().unwrap())
            .unwrap();
        assert_eq!(Preferences::parse(&auto.render("")).udp_batching, "auto");
        let junk = original
            .patched(json!({"udp_batching":"always"}).as_object().unwrap())
            .unwrap();
        assert!(junk.problem().is_some());
    }

    #[test]
    fn bitrate_meaning_defaults_to_video_total_is_stored_and_junk_is_refused() {
        let original = Preferences::parse("[host]\nport=48189\n");
        assert_eq!(original.bitrate_meaning, "video");
        assert!(
            !original
                .render("[host]\nport=48189\n")
                .contains("bitrate_meaning")
        );
        let total = original
            .patched(json!({"bitrate_meaning":"total"}).as_object().unwrap())
            .unwrap();
        assert_eq!(
            Preferences::parse(&total.render("")).bitrate_meaning,
            "total"
        );
        let junk = original
            .patched(json!({"bitrate_meaning":"audio"}).as_object().unwrap())
            .unwrap();
        assert!(junk.problem().is_some());
    }

    #[test]
    fn keyframe_pacing_defaults_to_auto_half_frame_is_stored_and_junk_is_refused() {
        let original = Preferences::parse("[host]\nport=48189\n");
        assert_eq!(original.keyframe_pacing, "auto");
        assert!(
            !original
                .render("[host]\nport=48189\n")
                .contains("keyframe_pacing")
        );
        let half = original
            .patched(json!({"keyframe_pacing":"half_frame"}).as_object().unwrap())
            .unwrap();
        assert_eq!(
            Preferences::parse(&half.render("")).keyframe_pacing,
            "half_frame"
        );
        let junk = original
            .patched(json!({"keyframe_pacing":"full"}).as_object().unwrap())
            .unwrap();
        assert!(junk.problem().is_some());
    }

    #[test]
    fn media_port_follows_the_quic_port_until_stored_and_refuses_a_clash() {
        let original = Preferences::parse("[host]\nport=50000\n");
        assert_eq!(original.to_json()["media_port"], 50001);
        assert!(
            !original
                .render("[host]\nport=50000\n")
                .contains("media_port")
        );
        let patch = |value: Value| {
            let mut map = Map::new();
            map.insert("media_port".into(), value);
            original.patched(&map).unwrap()
        };
        let fixed = patch(json!(48300));
        assert_eq!(fixed.problem(), None);
        assert_eq!(Preferences::parse(&fixed.render("")).media_port, 48300);
        for refused in [json!(50000), json!(80), json!(70000)] {
            assert!(patch(refused).problem().is_some());
        }
    }

    #[test]
    fn keep_awake_and_log_level_default_quietly_and_round_trip() {
        let original = Preferences::parse("[host]\nport=48189\n");
        assert!(original.keep_awake);
        assert_eq!(original.log_level, "normal");
        // Defaults stay out of a file that never had them.
        let rendered = original.render("[host]\nport=48189\n");
        assert!(!rendered.contains("keep_awake") && !rendered.contains("log_level"));
        let patch = json!({"keep_awake": false, "log_level": "detailed"});
        let next = original.patched(patch.as_object().unwrap()).unwrap();
        assert_eq!(next.problem(), None);
        let read = Preferences::parse(&next.render("[host]\nport=48189\n"));
        assert!(!read.keep_awake);
        assert_eq!(read.log_level, "detailed");
        let bad = json!({"log_level": "loud"});
        assert!(
            original
                .patched(bad.as_object().unwrap())
                .unwrap()
                .problem()
                .is_some()
        );
        assert_eq!(
            Preferences::parse("[host]\nlog_level=loud\n").log_level,
            "normal"
        );
    }
}
