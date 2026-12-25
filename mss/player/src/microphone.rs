//! This device's default microphone (PipeWire or Pulse, through SDL) as 20 ms frames of mono
//! 48 kHz S16 for the client-to-host voice path. Opened only while `streaming.microphone`
//! is on and the host takes it; nothing is recorded otherwise.
use anyhow::{Result, ensure};
use sdl3::sys::audio::*;

/// Samples of one frame: 20 ms of mono 48 kHz.
pub const MICROPHONE_FRAME_SAMPLES: usize = 960;
const FRAME_BYTES: i32 = (MICROPHONE_FRAME_SAMPLES * 2) as i32;
/// Voice older than this is skipped instead of sent late.
const MAX_BACKLOG_FRAMES: i32 = 5;

/// Whole frames to throw away so that a stalled sender catches up to one frame of backlog.
fn frames_to_skip(available_bytes: i32) -> i32 {
    let frames = available_bytes / FRAME_BYTES;
    if frames > MAX_BACKLOG_FRAMES {
        frames - 1
    } else {
        0
    }
}

pub struct Microphone {
    stream: *mut SDL_AudioStream,
    _audio: sdl3::AudioSubsystem,
    _sdl: sdl3::Sdl,
}
// SAFETY: SDL audio streams are internally locked; the stream is destroyed once, on drop.
unsafe impl Send for Microphone {}
impl Microphone {
    /// Opens the default recording device. On the thread that started SDL.
    pub fn open() -> Result<Self> {
        let sdl = sdl3::init().map_err(anyhow::Error::msg)?;
        let audio = sdl.audio().map_err(anyhow::Error::msg)?;
        let spec = SDL_AudioSpec {
            format: SDL_AUDIO_S16LE,
            channels: 1,
            freq: 48_000,
        };
        // SAFETY: the default recording device and a valid spec; pull mode.
        let stream = unsafe {
            SDL_OpenAudioDeviceStream(
                SDL_AUDIO_DEVICE_DEFAULT_RECORDING,
                &spec,
                None,
                std::ptr::null_mut(),
            )
        };
        ensure!(!stream.is_null(), "open microphone: {}", sdl3::get_error());
        let microphone = Self {
            stream,
            _audio: audio,
            _sdl: sdl,
        };
        // SAFETY: the live stream; `microphone` destroys it if this fails.
        ensure!(
            unsafe { SDL_ResumeAudioStreamDevice(stream) },
            "start microphone: {}",
            sdl3::get_error()
        );
        Ok(microphone)
    }
    /// The next whole frame, or `false` when less than one is recorded. Never blocks.
    pub fn read(&mut self, frame: &mut [i16; MICROPHONE_FRAME_SAMPLES]) -> Result<bool> {
        // SAFETY: the live stream; `frame` is valid for FRAME_BYTES.
        unsafe {
            let available = SDL_GetAudioStreamAvailable(self.stream);
            ensure!(available >= 0, "microphone: {}", sdl3::get_error());
            for _ in 0..=frames_to_skip(available) {
                if SDL_GetAudioStreamAvailable(self.stream) < FRAME_BYTES {
                    return Ok(false);
                }
                let read =
                    SDL_GetAudioStreamData(self.stream, frame.as_mut_ptr().cast(), FRAME_BYTES);
                ensure!(read == FRAME_BYTES, "microphone: {}", sdl3::get_error());
            }
        }
        if cfg!(target_endian = "big") {
            frame
                .iter_mut()
                .for_each(|sample| *sample = i16::from_le(*sample));
        }
        Ok(true)
    }
}
impl Drop for Microphone {
    fn drop(&mut self) {
        // SAFETY: created by SDL_OpenAudioDeviceStream, destroyed once; this closes the device.
        unsafe { SDL_DestroyAudioStream(self.stream) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_sender_skips_to_the_newest_frame_and_a_normal_one_skips_nothing() {
        for frames in 0..=MAX_BACKLOG_FRAMES {
            assert_eq!(frames_to_skip(frames * FRAME_BYTES + 10), 0);
        }
        assert_eq!(frames_to_skip(6 * FRAME_BYTES), 5);
        assert_eq!(frames_to_skip(50 * FRAME_BYTES + 3), 49);
    }
}
