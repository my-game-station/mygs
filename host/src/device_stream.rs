//! Host-owned settings for a paired receiver.

use crate::{ClientCapabilities, HostConfig, StreamTarget, private_file, quality::VideoOffer};
use anyhow::{Context, Result, ensure};
use mss_media::{VideoCodec, VideoConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, path::Path};

const FILE: &str = "device-stream.json";
pub type Values = Map<String, Value>;

#[derive(Clone, Default)]
pub struct Overrides {
    pub resolution: Option<(u32, u32)>,
    pub fps: Option<u32>,
    // Some(None) means Automatic.
    pub codec: Option<Option<VideoCodec>>,
    pub bitrate: Option<u32>,
    pub hdr: Option<bool>,
    /// The launch follows the game: the device's full screen wins over
    /// `resolution`.
    pub follow: bool,
}

#[derive(Serialize, Deserialize)]
struct Store {
    version: u32,
    devices: BTreeMap<String, Values>,
}

fn decode(data: Option<&[u8]>) -> Result<Store> {
    let store = match data {
        Some(data) => serde_json::from_slice(data)?,
        None => Store {
            version: 1,
            devices: BTreeMap::new(),
        },
    };
    ensure!(
        store.version == 1,
        "unsupported device stream settings version"
    );
    Ok(store)
}

fn read(profile: &Path) -> Result<Store> {
    decode(private_file::read_private_if_present(&profile.join(FILE))?.as_deref())
}

fn dimensions(value: &str) -> Option<(u32, u32)> {
    let (width, height) = value.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

fn normalize(values: Values) -> Result<Values> {
    let definitions: Vec<_> =
        mygs_library::settings_registry::device_stream_definitions().collect();
    values
        .into_iter()
        .map(|(key, value)| {
            let def = definitions
                .iter()
                .find(|entry| entry.key == key)
                .context("unknown device stream setting")?;
            if value.is_null() {
                return Ok((key, value));
            }
            let value = def.check(&value).context("invalid device stream setting")?;
            match key.as_str() {
                "display.resolution" => ensure!(
                    value.as_str().and_then(dimensions).is_some(),
                    "invalid stream resolution"
                ),
                "display.fps" => ensure!(
                    value.as_u64().is_some_and(|fps| (30..=240).contains(&fps)),
                    "invalid stream frame rate"
                ),
                _ => {}
            }
            Ok((key, value))
        })
        .collect()
}

impl Overrides {
    pub fn from_values(values: &Values) -> Self {
        let integer = |key: &str| {
            values
                .get(key)
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
        };
        Self {
            resolution: values
                .get("display.resolution")
                .and_then(Value::as_str)
                .and_then(dimensions),
            fps: integer("display.fps"),
            codec: values
                .get("streaming.video_codec")
                .map(|value| serde_json::from_value(value.clone()).ok()),
            bitrate: integer("streaming.bitrate"),
            hdr: values.get("display.hdr").and_then(Value::as_bool),
            follow: false,
        }
    }

    pub fn load(profile: &Path, id: &str) -> Result<Self> {
        Ok(read(profile)?
            .devices
            .get(id)
            .map_or_else(Self::default, Self::from_values))
    }

    /// Follow the game starts at the device's full screen, so the device's stream size on
    /// this host is not applied to that launch.
    pub fn following(mut self, target: Option<&StreamTarget>) -> Self {
        if target.is_some_and(|target| target.follow_game) {
            self.resolution = None;
            self.follow = true;
        }
        self
    }

    pub fn launch(
        &self,
        target: &mut Option<StreamTarget>,
        host: &HostConfig,
    ) -> Result<HostConfig> {
        if let Some(target) = target.as_mut() {
            if let Some((width, height)) = self.resolution {
                (target.width, target.height) = (width, height);
            }
            (target.width, target.height) = host.limits.size((target.width, target.height));
            if let Some(fps) = self.fps {
                target.fps = fps;
            }
            if let Some(offer) = target.quality.as_mut() {
                self.offer(offer);
            }
        }
        let mut config = match *target {
            Some(target) => target.session_config(host)?,
            None => host.clone(),
        };
        if let Some(resolution) = self.resolution {
            (config.video.width, config.video.height) = resolution;
        }
        if let Some(fps) = self.fps {
            config.video.fps = fps;
        }
        if let Some(Some(codec)) = self.codec {
            config.video.codec = codec;
            config.video.container = codec.container();
        }
        if let Some(bitrate) = self.bitrate.filter(|bitrate| *bitrate != 0) {
            config.video.bitrate_kbps = bitrate * 1000;
        }
        if self.hdr == Some(false) {
            config.video.hdr = false;
        }
        host.limits.video(&mut config.video);
        config.video.validate()?;
        Ok(config)
    }

    fn offer(&self, offer: &mut VideoOffer) {
        if let Some(Some(codec)) = self.codec {
            offer.h264 &= codec == VideoCodec::H264;
            offer.hevc &= codec == VideoCodec::Hevc;
            offer.av1 &= codec == VideoCodec::Av1;
            offer.hdr_hevc &= codec == VideoCodec::Hevc;
            offer.hdr_av1 &= codec == VideoCodec::Av1;
        }
        if let Some(bitrate) = self.bitrate {
            offer.bitrate_kbps = (bitrate != 0).then_some(bitrate * 1000);
            offer.adaptive = bitrate == 0;
        }
        if self.hdr == Some(false) {
            offer.hdr = false;
        }
    }

    pub fn attach(&self, caps: &mut ClientCapabilities) -> Result<()> {
        if self.resolution.is_some() || self.fps.is_some() {
            // With an override, negotiate from the session's committed size and
            // rate while retaining the receiver's advertised decoder ceiling.
            caps.target_resolution = false;
        }
        if let Some(codec) = self.codec {
            ensure!(
                codec.is_none_or(|codec| caps.codecs.contains(&codec)),
                mss_transport::QualityRefusal::StreamResumeMismatch
            );
            caps.preferred_codec = codec;
        }
        if let Some(bitrate) = self.bitrate {
            caps.bitrate_kbps = (bitrate != 0).then_some(bitrate * 1000);
            caps.adaptive_bitrate = bitrate == 0;
        }
        if self.hdr == Some(false) {
            caps.hdr = false;
        }
        Ok(())
    }

    pub fn log(&self, video: &VideoConfig, adaptive: bool, session_bitrate: bool) {
        let source = |device| if device { "device" } else { "global" };
        mygs_library::log::line(
            "host",
            &format!(
                "stream settings: resolution={}x{}({}) fps={}({}) codec={:?}({}) bitrate_kbps={}({}) adaptive={} hdr={}({})",
                video.width,
                video.height,
                if self.follow {
                    "follow"
                } else {
                    source(self.resolution.is_some())
                },
                video.fps,
                source(self.fps.is_some()),
                video.codec,
                source(self.codec.is_some()),
                video.bitrate_kbps,
                if session_bitrate {
                    "session"
                } else {
                    source(self.bitrate.is_some())
                },
                adaptive,
                video.hdr,
                source(self.hdr.is_some()),
            ),
        );
    }
}

/// Both owner and receiver operations use the profile lock so a concurrent
/// removal cannot authorize a write and a concurrent edit cannot lose fields.
pub fn edit(profile: &Path, id: &str, changes: Option<Values>) -> Value {
    let result = (|| -> Result<Value> {
        let changes = match changes.map(normalize).transpose() {
            Ok(changes) => changes,
            Err(_) => {
                return Ok(
                    json!({"ok":false,"reason":"invalid-device-stream-settings","error":"invalid-device-stream-settings"}),
                );
            }
        };
        private_file::edit_private_file(profile, FILE, |data| {
            let members = crate::group::member_kinds(profile)?;
            if !members.contains_key(id) {
                return Ok((
                    None,
                    json!({"ok":false,"reason":"unknown-device","error":"unknown-device"}),
                ));
            }
            let mut store = decode(data)?;
            let mut values = store.devices.remove(id).unwrap_or_default();
            let next = if let Some(changes) = changes {
                for (key, value) in changes {
                    if value.is_null() {
                        values.remove(&key);
                    } else {
                        values.insert(key, value);
                    }
                }
                store.devices.retain(|key, _| members.contains_key(key));
                if !values.is_empty() {
                    store.devices.insert(id.into(), values.clone());
                }
                Some(serde_json::to_vec(&store)?)
            } else {
                None
            };
            let fields: Vec<_> =
                mygs_library::settings_registry::device_stream_definitions().collect();
            Ok((next, json!({"ok":true,"values":values,"fields":fields})))
        })
    })();
    result.unwrap_or_else(|error| {
        mygs_library::log::line("host", &format!("device stream settings: {error:#}"));
        json!({"ok":false,"reason":"device-stream-settings-unavailable","error":"device-stream-settings-unavailable"})
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_limits_sit_over_a_device_override_at_launch() {
        let host = HostConfig {
            limits: crate::quality::StreamLimits::from_prefs(20, "1080p"),
            ..Default::default()
        };
        let values = serde_json::from_value(json!({
            "display.resolution":"3840x2160","streaming.bitrate":60
        }))
        .unwrap();
        let overrides = Overrides::from_values(&normalize(values).unwrap());
        let config = overrides.launch(&mut None, &host).unwrap();
        let video = &config.video;
        assert_eq!(
            (video.width, video.height, video.bitrate_kbps),
            (1920, 1080, 20_000)
        );
        // A device asking for less keeps its own choice.
        let low = Overrides::from_values(
            &normalize(serde_json::from_value(json!({"streaming.bitrate":8})).unwrap()).unwrap(),
        );
        assert_eq!(
            low.launch(&mut None, &host).unwrap().video.bitrate_kbps,
            8000
        );
    }

    #[test]
    fn device_overrides_win_over_requested_values_and_unset_fields_inherit() {
        let host = HostConfig::default();
        let mut target = Some(StreamTarget {
            width: 1920,
            height: 1080,
            fps: 30,
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
        });
        let values = serde_json::from_value(json!({
            "display.resolution":"1280x720","streaming.bitrate":0,"streaming.video_codec":"hevc"
        }))
        .unwrap();
        let overrides = Overrides::from_values(&normalize(values).unwrap());
        let requested = overrides.launch(&mut target, &host).unwrap();
        assert_eq!(
            (
                requested.video.width,
                requested.video.height,
                requested.video.fps
            ),
            (1280, 720, 30)
        );
        assert_eq!(requested.video.codec, VideoCodec::Hevc);
        let mut caps = ClientCapabilities {
            codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
            preferred_codec: Some(VideoCodec::H264),
            bitrate_kbps: Some(20_000),
            target_resolution: true,
            ..Default::default()
        };
        overrides.attach(&mut caps).unwrap();
        assert_eq!(caps.preferred_codec, Some(VideoCodec::Hevc));
        assert!(caps.adaptive_bitrate);
        assert_eq!(caps.bitrate_kbps, None);
        let b = Overrides::default().launch(&mut None, &host).unwrap();
        assert_eq!(
            (b.video.width, b.video.height, b.video.bitrate_kbps),
            (host.video.width, host.video.height, host.video.bitrate_kbps)
        );
    }

    #[test]
    fn a_screen_not_16_9_streams_under_the_hosts_max_resolution() {
        let host = HostConfig {
            limits: crate::quality::StreamLimits::from_prefs(0, "1080p"),
            ..HostConfig::default()
        };
        for (width, height) in [(1920, 1200), (3440, 1440), (1920, 1080), (1280, 800)] {
            let mut target = Some(StreamTarget {
                width,
                height,
                fps: 60,
                quality: None,
                aspect: None,
                fullscreen: None,
                hide_cursor: None,
                refresh_rate: None,
                vrr: None,
                follow_game: false,
                screen: None,
            });
            Overrides::default().launch(&mut target, &host).unwrap();
            let mut caps = ClientCapabilities {
                max_width: width,
                max_height: height,
                max_fps: 60,
                target_resolution: true,
                ..Default::default()
            };
            host.limits.caps(&mut caps);
            target.unwrap().check_capabilities(&caps).unwrap();
        }
    }

    #[test]
    fn follow_the_game_starts_at_the_full_screen_over_a_device_size() {
        let host = HostConfig::default();
        let target = |follow_game| StreamTarget {
            width: 3840,
            height: 2160,
            fps: 60,
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game,
            screen: None,
        };
        let values = serde_json::from_value(json!({"display.resolution":"1920x1080"})).unwrap();
        let saved = Overrides::from_values(&normalize(values).unwrap());
        for (follow, size) in [(true, (3840, 2160)), (false, (1920, 1080))] {
            let mut wanted = Some(target(follow));
            let overrides = saved.clone().following(wanted.as_ref());
            let config = overrides.launch(&mut wanted, &host).unwrap();
            assert_eq!((config.video.width, config.video.height), size, "{follow}");
            assert_eq!(overrides.follow, follow);
            // A follow launch also lets the stream take the screen's size.
            let mut caps = ClientCapabilities {
                target_resolution: true,
                ..Default::default()
            };
            overrides.attach(&mut caps).unwrap();
            assert_eq!(caps.target_resolution, follow);
        }
    }
}
