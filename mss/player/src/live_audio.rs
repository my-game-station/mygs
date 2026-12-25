//! Game-streaming audio output: an SDL device-bound AudioStream fed directly from
//! the network receive path, with a small adaptive jitter target.
//!
//! Method (same idea as Moonlight's SDL renderer, independently implemented):
//! - decoded 48 kHz stereo S16 PCM is appended with SDL_PutAudioStreamData from
//!   whichever thread receives it; SDL's device thread pulls on its own cadence;
//! - the queue level is held near a target by a gentle resampling ratio
//!   (max +-0.5%, inaudible) instead of dropping or inserting samples;
//! - only a large overflow (stall then burst) is trimmed, once, back to target;
//! - an underrun raises the target by one 5 ms step (bounded); a long clean run
//!   slowly lowers it again, so each network/device settles at its own minimum.
use super::controller_volume::FullVolume;
use anyhow::{Result, ensure};
use sdl3::sys::audio::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
/// Bytes of one S16 frame and of one millisecond for a channel count; 2, 6 (5.1) or
/// 8 (7.1), anything else is stereo.
fn frame_bytes(channels: u8) -> (u32, u32) {
    let frame = if matches!(channels, 6 | 8) {
        u32::from(channels) * 2
    } else {
        4
    };
    (frame, RATE / 1000 * frame)
}
/// Channels of the default playback device, for offering the host a surround layout.
pub fn output_channels() -> Option<u8> {
    let sdl = sdl3::init().ok()?;
    let _audio = sdl.audio().ok()?;
    let mut spec = SDL_AudioSpec::default();
    // SAFETY: valid out pointer; the frame count is optional.
    let ok = unsafe {
        SDL_GetAudioDeviceFormat(
            SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
            &mut spec,
            std::ptr::null_mut(),
        )
    };
    (ok && spec.channels > 0).then(|| spec.channels.min(255) as u8)
}
const STEP_MS: u32 = 5;
const MAX_RATIO_DEVIATION: f32 = 0.002;
/// Queue left when a packet arrives below this means the device nearly (or
/// actually) ran dry since the previous packet: treat as an underrun.
const LOW_WATER_MS: f32 = 1.5;
const WINDOW: Duration = Duration::from_millis(500);
const CLEAN_RUN_BEFORE_LOWERING: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LatencyProfile {
    Low,
    Balanced,
    Quality,
}
impl LatencyProfile {
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "low" | "low-latency" => Self::Low,
            "balanced" => Self::Balanced,
            "quality" | "best" | "best-quality" => Self::Quality,
            other => anyhow::bail!("unknown latency profile {other:?} (low|balanced|quality)"),
        })
    }
    /// Minimum queued audio beyond the device period.
    fn base_target_ms(self) -> u32 {
        match self {
            Self::Low => 15,
            Self::Balanced => 25,
            Self::Quality => 40,
        }
    }
    /// Largest cushion the adaptation may grow to (covers Wi-Fi stalls).
    fn max_target_ms(self) -> u32 {
        match self {
            Self::Low => 50,
            Self::Balanced => 80,
            Self::Quality => 120,
        }
    }
    /// Requested device period in frames (PipeWire node.latency etc).
    fn device_frames(self) -> u32 {
        match self {
            Self::Low => 256,
            Self::Balanced => 480,
            Self::Quality => 960,
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct AudioStats {
    pub underruns: u64,
    pub trimmed_frames: u64,
    pub target_ms: u32,
    pub queued_ms: u32,
    pub device_frames: u32,
    pub ratio: f32,
}

struct Control {
    started: bool,
    trimming: bool,
    max_target: u32,
    target: u32,
    base: u32,
    level: f32,
    ratio: f32,
    last_underrun: Instant,
    last_lowered: Instant,
    last_report: Instant,
    last_push: Option<Instant>,
    max_gap: Duration,
    min_queued: u32,
    window_start: Instant,
    window_min: u32,
}

/// Owned SDL stream. SDL audio streams are internally locked and documented as
/// usable from any thread; all access here goes through the stream pointer only.
pub struct LiveAudio {
    stream: *mut SDL_AudioStream,
    control: Mutex<Control>,
    underruns: AtomicU64,
    muted: std::sync::atomic::AtomicBool,
    trimmed: AtomicU64,
    device_frames: u32,
    /// Bytes per S16 frame and per millisecond of the stream's layout.
    frame: u32,
    ms: u32,
    _audio: sdl3::AudioSubsystem,
    _sdl: sdl3::Sdl,
}
unsafe impl Send for LiveAudio {}
unsafe impl Sync for LiveAudio {}

impl LiveAudio {
    /// `channels` is 2, 6 (5.1) or 8 (7.1) in WAVE order, which is SDL's own order; SDL
    /// mixes it into whatever the device has.
    pub fn open(profile: LatencyProfile, channels: u8) -> Result<Self> {
        let (frame, ms) = frame_bytes(channels);
        let frames = std::env::var("MYGS_AUDIO_DEVICE_FRAMES")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| (64..=4096).contains(v))
            .unwrap_or(profile.device_frames());
        sdl3::hint::set("SDL_AUDIO_DEVICE_SAMPLE_FRAMES", &frames.to_string());
        sdl3::hint::set("SDL_AUDIO_DEVICE_STREAM_ROLE", "Game");
        let sdl = sdl3::init().map_err(anyhow::Error::msg)?;
        let audio = sdl.audio().map_err(anyhow::Error::msg)?;
        let spec = SDL_AudioSpec {
            format: SDL_AUDIO_S16LE,
            channels: (frame / 2) as i32,
            freq: RATE as i32,
        };
        // SAFETY: valid spec pointer; no callback (push mode).
        let stream = unsafe {
            SDL_OpenAudioDeviceStream(
                SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
                &spec,
                None,
                std::ptr::null_mut(),
            )
        };
        ensure!(!stream.is_null(), "open audio: {}", sdl3::get_error());
        let mut device_spec = SDL_AudioSpec::default();
        let mut device_frames = 0;
        // SAFETY: stream is live.
        let ok = unsafe {
            SDL_GetAudioDeviceFormat(
                SDL_GetAudioStreamDevice(stream),
                &mut device_spec,
                &mut device_frames,
            )
        };
        let device_frames = if ok && device_frames > 0 {
            device_frames as u32
        } else {
            frames
        };
        // The device pulls one period at a time; keep at least 1.5 periods queued.
        let period_ms = device_frames * 1000 / RATE;
        let base = profile.base_target_ms().max(period_ms * 3 / 2 + 5);
        let target = std::env::var("MYGS_AUDIO_TARGET_MS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| (5..=200).contains(v))
            .unwrap_or(base);
        eprintln!(
            "MyGS audio: device period {device_frames} frames ({period_ms} ms, {} Hz {} ch), jitter target {target} ms, profile {profile:?}",
            device_spec.freq, device_spec.channels
        );
        let now = Instant::now();
        Ok(Self {
            stream,
            control: Mutex::new(Control {
                started: false,
                trimming: false,
                max_target: profile.max_target_ms().max(target) * ms,
                target: target * ms,
                base: target * ms,
                level: 0.,
                ratio: 1.,
                last_underrun: now,
                last_lowered: now,
                last_report: now,
                last_push: None,
                max_gap: Duration::ZERO,
                min_queued: u32::MAX,
                window_start: now,
                window_min: u32::MAX,
            }),
            underruns: AtomicU64::new(0),
            muted: Default::default(),
            trimmed: AtomicU64::new(0),
            device_frames,
            frame,
            ms,
            _audio: audio,
            _sdl: sdl,
        })
    }

    /// `streaming.mute_unfocused`: silence by gain, so the queue and its timing go on.
    pub fn set_muted(&self, muted: bool) {
        if self.muted.swap(muted, Relaxed) != muted {
            // SAFETY: stream is live for self's lifetime.
            unsafe { SDL_SetAudioStreamGain(self.stream, if muted { 0.0 } else { 1.0 }) };
        }
    }
    pub fn muted(&self) -> bool {
        self.muted.load(Relaxed)
    }

    fn queued(&self) -> u32 {
        // SAFETY: stream is live for self's lifetime.
        unsafe { SDL_GetAudioStreamQueued(self.stream) }.max(0) as u32
    }

    /// Append decoded interleaved S16LE PCM of the stream's layout.
    pub fn push(&self, pcm: &[u8]) -> Result<()> {
        let ms = self.ms;
        ensure!(
            pcm.len().is_multiple_of(self.frame as usize) && !pcm.is_empty(),
            "invalid PCM"
        );
        let mut c = self
            .control
            .lock()
            .map_err(|_| anyhow::anyhow!("audio control poisoned"))?;
        let now = Instant::now();
        let before = self.queued();
        let gap = c
            .last_push
            .map_or(Duration::ZERO, |last| now.duration_since(last));
        c.max_gap = c.max_gap.max(gap);
        c.last_push = Some(now);
        c.min_queued = c.min_queued.min(before);
        c.window_min = c.window_min.min(before);
        if c.started && (before as f32) < LOW_WATER_MS * ms as f32 {
            // The device (nearly) ran dry: arrival jitter (typically a Wi-Fi
            // stall) exceeded the cushion. Size the cushion to the stall just
            // seen. No silence is inserted: the packets held up by the stall
            // arrive as a burst right after this one and refill the queue to
            // about the stall length by themselves; the rate controller then
            // holds it there instead of draining it.
            if now.duration_since(c.last_underrun) > Duration::from_millis(100) {
                self.underruns.fetch_add(1, Relaxed);
            }
            let stall = (gap.as_micros() as u32 / 1000).saturating_add(STEP_MS) * ms;
            // A gap longer than the largest cushion is an outage (game loading,
            // host restart), not jitter: no cushion could have hidden it. Its audio
            // may be lost for good, so the cushion fills again as at the start.
            if stall > c.max_target {
                // SAFETY: live stream.
                if unsafe { SDL_PauseAudioStreamDevice(self.stream) } {
                    c.started = false;
                }
            } else {
                c.target = c
                    .target
                    .saturating_add(STEP_MS * ms)
                    .max(stall)
                    .min(c.max_target);
            }
            c.last_underrun = now;
        }
        if now.duration_since(c.window_start) >= WINDOW {
            // Low-water control: if the queue never dipped below the target's
            // half for a whole clean run, the cushion is larger than the jitter.
            let low = c.window_min;
            c.window_start = now;
            c.window_min = u32::MAX;
            if low > c.target / 2 + 3 * ms
                && now.duration_since(c.last_underrun) > CLEAN_RUN_BEFORE_LOWERING
                && now.duration_since(c.last_lowered) > Duration::from_secs(2)
                && c.target > c.base
            {
                c.target -= ms;
                c.last_lowered = now;
            }
        }
        // A stall followed by a burst leaves the queue far above target. Drop
        // whole incoming packets (one contiguous cut, right after the stall the
        // listener already heard) until it is back near target, instead of
        // carrying the extra latency for tens of seconds.
        if c.started && before > c.target + (20 * ms).max(c.target) {
            c.trimming = true;
        }
        if c.trimming {
            if before > c.target + 5 * ms {
                self.trimmed
                    .fetch_add((pcm.len() / self.frame as usize) as u64, Relaxed);
                return Ok(());
            }
            c.trimming = false;
            c.level = before as f32;
        }
        // SAFETY: pcm is a valid slice for its length.
        ensure!(
            unsafe { SDL_PutAudioStreamData(self.stream, pcm.as_ptr().cast(), pcm.len() as i32) },
            "queue audio: {}",
            sdl3::get_error()
        );
        let queued = self.queued();
        if !c.started {
            if queued >= c.target {
                c.started = true;
                c.level = queued as f32;
                // SAFETY: live stream.
                ensure!(
                    unsafe { SDL_ResumeAudioStreamDevice(self.stream) },
                    "resume audio"
                );
            }
            return Ok(());
        }
        // Level is sampled at packet arrival (just after append), so it rides
        // above the device-pull sawtooth; smooth over ~0.5 s of 5 ms packets.
        c.level += (queued as f32 - c.level) * 0.01;
        let error = (c.level - c.target as f32) / (c.target as f32).max(1.);
        let ratio = 1. + (error * 0.004).clamp(-MAX_RATIO_DEVIATION, MAX_RATIO_DEVIATION);
        if (ratio - c.ratio).abs() > 0.0002 {
            c.ratio = ratio;
            // SAFETY: live stream.
            unsafe { SDL_SetAudioStreamFrequencyRatio(self.stream, ratio) };
        }
        if now.duration_since(c.last_report) >= Duration::from_secs(1)
            && std::env::var_os("MYGS_AUDIO_STATS").is_some()
        {
            c.last_report = now;
            let s = self.stats_locked(&c);
            eprintln!(
                "MyGS audio stats: queued={}ms min_before_push={:.1}ms max_push_gap={:.1}ms target={}ms ratio={:.4} underruns={} trimmed_frames={}",
                s.queued_ms,
                c.min_queued as f32 / ms as f32,
                c.max_gap.as_secs_f32() * 1000.,
                s.target_ms,
                s.ratio,
                s.underruns,
                s.trimmed_frames
            );
            c.max_gap = Duration::ZERO;
            c.min_queued = u32::MAX;
        }
        Ok(())
    }

    fn stats_locked(&self, c: &Control) -> AudioStats {
        AudioStats {
            underruns: self.underruns.load(Relaxed),
            trimmed_frames: self.trimmed.load(Relaxed),
            target_ms: c.target / self.ms,
            queued_ms: self.queued() / self.ms,
            device_frames: self.device_frames,
            ratio: c.ratio,
        }
    }
    pub fn stats(&self) -> AudioStats {
        match self.control.lock() {
            Ok(c) => self.stats_locked(&c),
            Err(_) => AudioStats::default(),
        }
    }
}
/// The physical DualSense's USB audio function on the device that holds the controller
/// (4 channels: speaker FL/FR, haptic actuators RL/RR), fed with the game's output.
pub struct ControllerSpeaker {
    stream: *mut SDL_AudioStream,
    /// Times the queue was cleared for exceeding the limit (diagnostics only).
    clears: AtomicU32,
    /// The output's own volume, at full while the game plays on it.
    volume: Option<FullVolume>,
    _audio: sdl3::AudioSubsystem,
    _sdl: sdl3::Sdl,
}
unsafe impl Send for ControllerSpeaker {}
unsafe impl Sync for ControllerSpeaker {}
/// Haptics are felt: never build up more than this behind the actuators.
const CONTROLLER_MAX_QUEUE_MS: u32 = 30;
impl ControllerSpeaker {
    /// Opens the single 4-channel "DualSense"/"Wireless Controller" output. On the thread
    /// that started SDL (`sdl3::init` refuses any other); the device open blocks it once.
    pub fn open() -> Result<Self> {
        let sdl = sdl3::init().map_err(anyhow::Error::msg)?;
        let audio = sdl.audio().map_err(anyhow::Error::msg)?;
        let mut count = 0;
        // SAFETY: SDL returns an owned array of count ids, freed below.
        let ids = unsafe { SDL_GetAudioPlaybackDevices(&mut count) };
        ensure!(!ids.is_null(), "enumerate audio: {}", sdl3::get_error());
        let mut found = vec![];
        for i in 0..count.max(0) as usize {
            // SAFETY: i < count; the name pointer is SDL-owned and NUL-terminated.
            let id = unsafe { *ids.add(i) };
            let name = unsafe { SDL_GetAudioDeviceName(id) };
            if name.is_null() {
                continue;
            }
            let name = unsafe { std::ffi::CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned();
            let mut spec = SDL_AudioSpec::default();
            // SAFETY: a listed device id; SDL writes one spec.
            let ok = unsafe { SDL_GetAudioDeviceFormat(id, &mut spec, std::ptr::null_mut()) };
            let controller = name.contains("DualSense") || name.contains("Wireless Controller");
            if ok && spec.channels == 4 && controller {
                found.push((id, name));
            }
        }
        // SAFETY: the array SDL returned above, freed once.
        unsafe { sdl3::sys::stdinc::SDL_free(ids.cast()) };
        ensure!(
            found.len() == 1,
            "expected one 4-channel DualSense audio output, found {}",
            found.len()
        );
        let (device, name) = found.remove(0);
        let spec = SDL_AudioSpec {
            format: SDL_AUDIO_S16LE,
            channels: 4,
            freq: RATE as i32,
        };
        // SAFETY: valid device id and spec; push mode.
        let stream =
            unsafe { SDL_OpenAudioDeviceStream(device, &spec, None, std::ptr::null_mut()) };
        ensure!(
            !stream.is_null(),
            "open controller audio: {}",
            sdl3::get_error()
        );
        let mut speaker = Self {
            stream,
            clears: AtomicU32::new(0),
            volume: None,
            _audio: audio,
            _sdl: sdl,
        };
        // SAFETY: the live stream; `speaker` destroys it if this fails.
        ensure!(
            unsafe { SDL_ResumeAudioStreamDevice(stream) },
            "resume controller audio"
        );
        eprintln!("MyGS controller audio: speaker and haptics on '{name}'");
        speaker.volume = Some(FullVolume::hold(&name));
        Ok(speaker)
    }
    pub fn push(&self, pcm: &[u8]) -> Result<()> {
        ensure!(pcm.len().is_multiple_of(8), "invalid 4-channel PCM");
        let limit = (CONTROLLER_MAX_QUEUE_MS * RATE / 1000 * 8) as i32;
        // SAFETY: live stream; pcm valid for its length.
        unsafe {
            if SDL_GetAudioStreamQueued(self.stream) > limit {
                SDL_ClearAudioStream(self.stream);
                self.clears.fetch_add(1, Relaxed);
            }
            ensure!(
                SDL_PutAudioStreamData(self.stream, pcm.as_ptr().cast(), pcm.len() as i32),
                "queue controller audio: {}",
                sdl3::get_error()
            );
        }
        Ok(())
    }
    /// Queue clears since the last call, for `MYGS_AUDIO_STATS`.
    pub fn take_clears(&self) -> u32 {
        self.clears.swap(0, Relaxed)
    }
    /// Closes the output here, on the SDL thread. Dropping what comes back restores the
    /// output's volume and waits for it: do that off a timing-critical thread. A plain drop
    /// of the speaker does both at once.
    pub fn close(mut self) -> impl Send + 'static {
        self.volume.take()
    }
}
impl Drop for ControllerSpeaker {
    fn drop(&mut self) {
        // SAFETY: created by SDL_OpenAudioDeviceStream, destroyed once.
        unsafe { SDL_DestroyAudioStream(self.stream) };
    }
}
impl Drop for LiveAudio {
    fn drop(&mut self) {
        // SAFETY: stream created by SDL_OpenAudioDeviceStream and destroyed once;
        // this also closes the logical device.
        unsafe { SDL_DestroyAudioStream(self.stream) };
    }
}
#[cfg(test)]
mod tests {
    /// Closing SDL audio frees every audio stream in the process, including the ones
    /// other tests convert with, so `test` runs alone in a child process. True there.
    fn alone(test: &str) -> bool {
        if std::env::var_os("MYGS_LIVE_AUDIO_CHILD").is_some() {
            sdl3::hint::set("SDL_AUDIO_DRIVER", "dummy");
            return true;
        }
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("live_audio::tests::{test}"),
                "--nocapture",
            ])
            .env("MYGS_LIVE_AUDIO_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        false
    }
    #[test]
    fn an_outage_fills_the_cushion_again_without_growing_it() {
        if !alone("an_outage_fills_the_cushion_again_without_growing_it") {
            return;
        }
        let audio = super::LiveAudio::open(super::LatencyProfile::Balanced, 2).unwrap();
        let packet = vec![0; audio.ms as usize * 5];
        let target = audio.stats().target_ms;
        let started = || audio.control.lock().unwrap().started;
        let fill = || {
            for _ in 0..target / 5 {
                assert!(!started());
                audio.push(&packet).unwrap();
            }
            assert!(started());
        };
        fill();
        std::thread::sleep(std::time::Duration::from_millis(400));
        // The first packet after the outage already counts toward the new cushion.
        audio.push(&packet).unwrap();
        for _ in 1..target / 5 {
            assert!(!started());
            audio.push(&packet).unwrap();
        }
        assert!(started());
        assert_eq!(audio.stats().target_ms, target);
    }
    #[test]
    fn mute_sets_the_stream_gain_and_unmute_restores_it() {
        if !alone("mute_sets_the_stream_gain_and_unmute_restores_it") {
            return;
        }
        let audio = super::LiveAudio::open(super::LatencyProfile::Balanced, 2).unwrap();
        // SAFETY: the live stream of `audio`.
        let gain = || unsafe { super::SDL_GetAudioStreamGain(audio.stream) };
        assert!(!audio.muted());
        assert_eq!(gain(), 1.0);
        audio.set_muted(true);
        assert!(audio.muted());
        assert_eq!(gain(), 0.0);
        audio.set_muted(true);
        audio.set_muted(false);
        assert!(!audio.muted());
        assert_eq!(gain(), 1.0);
    }
    #[test]
    fn queue_maths_follow_the_channel_count() {
        // Stereo is the 4 bytes a frame and 192 bytes a millisecond it always was.
        for stereo in [0, 2, 4, 7] {
            assert_eq!(super::frame_bytes(stereo), (4, 192));
        }
        assert_eq!(super::frame_bytes(6), (12, 576));
        assert_eq!(super::frame_bytes(8), (16, 768));
        // One 5 ms packet of each layout is five milliseconds of queue.
        for layout in [2u8, 6, 8] {
            assert_eq!(
                super::frame_bytes(layout).1 * 5,
                240 * u32::from(layout) * 2
            );
        }
    }
}
