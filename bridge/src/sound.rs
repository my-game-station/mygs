//! Bounded UI feedback on a lazily opened PulseAudio stream. Native controller
//! events cannot unlock WebKit's gesture-gated AudioContext.
//!
//! The synthesis matches the retired web app's WebAudio path (`sounds.ts`): a triangle
//! starting at phase 0, an 8 ms exponential attack from 1e-4 to the peak, an
//! exponential decay to `TAIL` of the peak and a 5 ms linear fade to silence. The frontend owns the
//! gain (`SOUND_GAIN` times the tapered volume) and sends it with each cue.
use serde::Deserialize;
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::{
    OnceLock,
    mpsc::{self, Receiver, SyncSender, TryRecvError},
};

const RATE: u32 = 44_100;
const BLOCK: usize = 441;
const ATTACK: f32 = 0.008;
const FLOOR: f32 = 1e-4;
/// Decay target relative to the peak (-34 dB); main decayed to 1e-4, which left
/// only ~15 ms audible and was masked by room noise.
const TAIL: f32 = 0.02;
const FADE: f32 = 0.005;
/// Overlapping cues are summed, like WebAudio. A cue arriving when all voices
/// are busy is dropped rather than cutting a playing voice (which would click).
const VOICES: usize = 4;
/// Silent blocks (10 ms each) before the stream is closed so the sink can suspend.
const IDLE_BLOCKS: usize = 150;
/// Linear below the knee, then a tanh curve that approaches `LIMIT`.
/// Mirrors `softLimit` in the retired web app's `sounds.ts`.
const KNEE: f32 = 0.6;
const LIMIT: f32 = 0.89;
/// Upper bound on the gain the frontend may send (it sends at most 9).
const MAX_GAIN: f32 = 12.0;

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Note {
    frequency: f32,
    end: Option<f32>,
    delay: f32,
    duration: f32,
    level: f32,
}
#[derive(Debug, Deserialize)]
pub(crate) struct Cue {
    notes: Vec<Note>,
    gain: f32,
}

pub(crate) fn limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        (KNEE + (LIMIT - KNEE) * ((a - KNEE) / (LIMIT - KNEE)).tanh()).copysign(x)
    }
}

impl Cue {
    fn valid(&self) -> bool {
        (0.0..=MAX_GAIN).contains(&self.gain)
            && !self.notes.is_empty()
            && self.notes.len() <= 4
            && self.notes.iter().all(|n| {
                (20.0..=20_000.0).contains(&n.frequency)
                    && n.end.is_none_or(|f| (20.0..=20_000.0).contains(&f))
                    && (0.0..=0.25).contains(&n.delay)
                    && (0.01..=0.25).contains(&n.duration)
                    && (0.0..=0.2).contains(&n.level)
            })
    }
    /// Unlimited mono samples; the mixer applies the limiter after summing.
    fn samples(&self) -> Vec<f32> {
        let duration = self
            .notes
            .iter()
            .map(|n| n.delay + n.duration)
            .fold(0.0_f32, f32::max);
        let mut samples = vec![0.0; (duration * RATE as f32).round() as usize];
        for n in &self.notes {
            let peak = n.level * self.gain;
            if peak <= FLOOR {
                continue;
            }
            let mut phase = 0.0_f32;
            let start = (n.delay * RATE as f32).round() as usize;
            for (i, sample) in samples.iter_mut().enumerate().skip(start) {
                let t = (i - start) as f32 / RATE as f32;
                if t >= n.duration {
                    break;
                }
                // Same as WebAudio's triangle: 0 at phase 0, rising first.
                let triangle = 4.0 * ((phase + 0.75).fract() - 0.5).abs() - 1.0;
                // Same as the WebAudio exponential, exponential and linear ramps.
                let envelope = if t < ATTACK {
                    FLOOR * (peak / FLOOR).powf(t / ATTACK)
                } else if t < n.duration - FADE {
                    peak * TAIL.powf((t - ATTACK) / (n.duration - FADE - ATTACK))
                } else {
                    peak * TAIL * (n.duration - t) / FADE
                };
                *sample += triangle * envelope;
                let frequency =
                    n.frequency * (n.end.unwrap_or(n.frequency) / n.frequency).powf(t / n.duration);
                phase = (phase + frequency / RATE as f32).fract();
            }
        }
        samples
    }
}

struct Voice {
    samples: Vec<f32>,
    offset: usize,
}
/// Sum the active voices into one limited block and drop finished voices.
/// Returns whether the block carried any signal.
fn mix(voices: &mut Vec<Voice>, block: &mut [f32]) -> bool {
    block.fill(0.0);
    for voice in voices.iter_mut() {
        let remaining = &voice.samples[voice.offset..];
        let n = remaining.len().min(block.len());
        for (out, x) in block.iter_mut().zip(&remaining[..n]) {
            *out += x;
        }
        voice.offset += n;
    }
    voices.retain(|v| v.offset < v.samples.len());
    let mut active = false;
    for x in block.iter_mut() {
        *x = limit(*x);
        active |= *x != 0.0;
    }
    active
}
fn add(voices: &mut Vec<Voice>, cue: Cue) {
    if voices.len() < VOICES {
        voices.push(Voice {
            samples: cue.samples(),
            offset: 0,
        });
    }
}

fn worker(receiver: Receiver<Cue>) {
    let mut voices = Vec::with_capacity(VOICES);
    let mut output: Option<Stream> = None;
    let mut idle = 0;
    let mut block = [0.0_f32; BLOCK];
    loop {
        if output.is_none() {
            // Closed: sleep until the next cue, then open lazily.
            let Ok(cue) = receiver.recv() else { return };
            add(&mut voices, cue);
            output = Stream::open();
            if output.is_none() {
                voices.clear();
                continue;
            }
            idle = 0;
        }
        loop {
            match receiver.try_recv() {
                Ok(cue) => add(&mut voices, cue),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        // Keep the small native buffer serviced while cues may follow, so a new
        // cue starts within one block instead of after a drained Bluetooth buffer.
        idle = if mix(&mut voices, &mut block) || !voices.is_empty() {
            0
        } else {
            idle + 1
        };
        let written = output.as_mut().is_some_and(|o| o.write(&block));
        if !written || idle >= IDLE_BLOCKS {
            output = None;
            voices.clear();
        }
    }
}

/// Gain over the note levels at full volume (`SOUND_GAIN` in sounds.ts).
pub const SOUND_GAIN: f64 = 9.0;
/// The cue names, as `SoundKind` in sounds.ts.
pub const KINDS: [&str; 8] = [
    "navigate", "hover", "confirm", "back", "page", "on", "off", "error",
];
type Tone = (f64, Option<f64>, f64, f64, f64);

/// Each cue's notes as (frequency, end, delay, duration, level), from the web app's `soundNotes`.
fn notes(kind: &str) -> Option<&'static [Tone]> {
    Some(match kind {
        "navigate" => &[(620.0, Some(780.0), 0.0, 0.075, 0.12)],
        "hover" => &[(880.0, Some(740.0), 0.0, 0.055, 0.075)],
        "confirm" => &[
            (660.0, None, 0.0, 0.09, 0.14),
            (990.0, None, 0.065, 0.13, 0.12),
        ],
        "back" => &[(580.0, Some(350.0), 0.0, 0.13, 0.13)],
        "page" => &[
            (440.0, None, 0.0, 0.08, 0.11),
            (660.0, None, 0.055, 0.1, 0.12),
        ],
        "on" => &[
            (520.0, None, 0.0, 0.08, 0.13),
            (1040.0, None, 0.065, 0.14, 0.12),
        ],
        "error" => &[(240.0, Some(130.0), 0.0, 0.16, 0.12)],
        "off" => &[
            (820.0, None, 0.0, 0.08, 0.12),
            (410.0, None, 0.065, 0.13, 0.12),
        ],
        _ => return None,
    })
}

/// The `play` payload for a cue at a volume (0 to 100); `None` for an unknown cue or a silent
/// volume.
pub fn cue_payload(kind: &str, volume: f64) -> Option<serde_json::Value> {
    let v = volume.clamp(0.0, 100.0) / 100.0;
    let gain = SOUND_GAIN * v * v;
    let notes: Vec<_> = notes(kind)?
        .iter()
        .map(|&(frequency, end, delay, duration, level)| {
            let mut note = serde_json::json!({
                "frequency": frequency, "delay": delay, "duration": duration, "level": level
            });
            if let Some(end) = end {
                note["end"] = end.into();
            }
            note
        })
        .collect();
    (gain > 0.0).then(|| serde_json::json!({"notes": notes, "gain": gain}))
}

pub fn play(value: serde_json::Value) -> Result<(), String> {
    let cue: Cue = serde_json::from_value(value).map_err(|_| "Invalid sound cue")?;
    if !cue.valid() {
        return Err("Invalid sound cue".into());
    }
    static SENDER: OnceLock<Option<SyncSender<Cue>>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel::<Cue>(8);
        std::thread::Builder::new()
            .name("mygs-ui-sound".into())
            .spawn(move || worker(receiver))
            .ok()
            .map(|_| sender)
    });
    // Optional feedback must neither block input nor build a queue of stale cues.
    match sender {
        Some(sender) => {
            let _ = sender.try_send(cue);
            Ok(())
        }
        None => Err("Sound worker unavailable".into()),
    }
}

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}
#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}
#[link(name = "pulse-simple")]
unsafe extern "C" {
    fn pa_simple_new(
        server: *const c_char,
        name: *const c_char,
        dir: c_int,
        device: *const c_char,
        stream: *const c_char,
        spec: *const SampleSpec,
        map: *const c_void,
        attr: *const BufferAttr,
        error: *mut c_int,
    ) -> *mut c_void;
    fn pa_simple_write(
        stream: *mut c_void,
        data: *const c_void,
        bytes: usize,
        error: *mut c_int,
    ) -> c_int;
    fn pa_simple_free(stream: *mut c_void);
}
struct Stream(*mut c_void);
impl Stream {
    fn open() -> Option<Self> {
        let name = CString::new("MyGS").unwrap();
        let title = CString::new("Interface sounds").unwrap();
        // PA_SAMPLE_FLOAT32LE/BE; PA_STREAM_PLAYBACK is 1.
        let spec = SampleSpec {
            format: if cfg!(target_endian = "little") { 5 } else { 6 },
            rate: RATE,
            channels: 1,
        };
        let attr = BufferAttr {
            maxlength: u32::MAX,
            tlength: (BLOCK * 8) as u32,
            prebuf: 0,
            minreq: (BLOCK * 4) as u32,
            fragsize: u32::MAX,
        };
        let ptr = unsafe {
            pa_simple_new(
                std::ptr::null(),
                name.as_ptr(),
                1,
                std::ptr::null(),
                title.as_ptr(),
                &spec,
                std::ptr::null(),
                &attr,
                std::ptr::null_mut(),
            )
        };
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
    fn write(&mut self, samples: &[f32]) -> bool {
        unsafe {
            pa_simple_write(
                self.0,
                samples.as_ptr().cast(),
                std::mem::size_of_val(samples),
                std::ptr::null_mut(),
            ) >= 0
        }
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            pa_simple_free(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The frontend gain for a volume: `SOUND_GAIN * (volume / 100)^2`.
    fn gain(volume: f32) -> f32 {
        9.0 * (volume / 100.0).powi(2)
    }
    fn cue(volume: f32) -> Cue {
        serde_json::from_value(serde_json::json!({"gain":gain(volume),"notes":[{"frequency":620,"end":780,"delay":0,"duration":0.075,"level":0.12}]})).unwrap()
    }
    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32).sqrt()
    }
    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |a, x| a.max(x.abs()))
    }
    fn render(cues: Vec<(usize, Cue)>, len: usize) -> Vec<f32> {
        let mut voices = Vec::new();
        let mut out = Vec::new();
        let mut cues = cues.into_iter().peekable();
        let mut block = [0.0; BLOCK];
        while out.len() < len {
            while cues.peek().is_some_and(|(at, _)| *at <= out.len()) {
                add(&mut voices, cues.next().unwrap().1);
            }
            mix(&mut voices, &mut block);
            out.extend_from_slice(&block);
        }
        out
    }
    #[test]
    fn every_cue_is_valid_and_plays_at_the_gain() {
        for kind in KINDS {
            let cue: Cue = serde_json::from_value(cue_payload(kind, 100.0).expect(kind)).unwrap();
            assert!(cue.valid(), "{kind}");
        }
        assert_eq!(cue_payload("navigate", 100.0).unwrap()["gain"], 9.0);
        assert_eq!(cue_payload("navigate", 50.0).unwrap()["gain"], 2.25);
        assert!(
            cue_payload("navigate", 0.0).is_none(),
            "muted plays nothing"
        );
        assert!(cue_payload("nonsense", 70.0).is_none());
    }

    #[test]
    fn bounds_reject_unbounded_or_nonfinite_work() {
        let mut c = cue(70.0);
        assert!(c.valid());
        c.notes[0].duration = 50.0;
        assert!(!c.valid());
        c = cue(70.0);
        c.notes[0].frequency = f32::NAN;
        assert!(!c.valid());
        c = cue(70.0);
        c.notes = vec![c.notes[0].clone(); 5];
        assert!(!c.valid());
        c = cue(70.0);
        c.gain = 13.0;
        assert!(!c.valid());
        c.gain = f32::NAN;
        assert!(!c.valid());
    }
    #[test]
    fn envelope_is_a_percussive_exponential_blip() {
        let s = cue(100.0).samples();
        assert_eq!(s.len(), 3308);
        assert!(s[0].abs() < 1e-6, "triangle and envelope start at 0");
        let window = |from: f32, to: f32| peak(&s[(from * 44.1) as usize..(to * 44.1) as usize]);
        let p = peak(&s);
        // Peak 0.12 x 9 = 1.08 (the mixer's soft limiter brings it under LIMIT).
        assert!((0.95..=1.09).contains(&p), "peak={p}");
        assert!(limit(p) <= LIMIT);
        assert!(
            window(0.0, 10.0) >= 0.98 * p,
            "peak must fall within the first 10 ms"
        );
        // Exponential decay, no flat hold: about -18 dB by 40 ms, silent at the end.
        assert!(window(20.0, 25.0) < 0.75 * p);
        assert!(window(40.0, 45.0) < 0.2 * p);
        assert!(window(74.0, 75.0) < 0.01);
        assert!(s[s.len() - 1].abs() < 0.002, "the fade ends near silence");
        let r = rms(&s);
        assert!(r > 0.14, "navigate at 100% must carry energy, RMS={r}");
        assert!(rms(&cue(70.0).samples()) > 0.07);
    }
    #[test]
    fn volume_steps_are_audible_across_the_slider() {
        // Linear amplitude made 80 -> 100 only +1.9 dB, which the owner could not hear.
        let db = |a: f32, b: f32| 20.0 * (rms(&cue(b).samples()) / rms(&cue(a).samples())).log10();
        let (low, high) = (db(80.0, 100.0), db(15.0, 70.0));
        assert!(
            low > 3.5 && high > 18.0,
            "15 -> 70 gave {high} dB, 80 -> 100 gave {low} dB"
        );
        assert!(cue(0.0).samples().iter().all(|x| *x == 0.0));
    }
    #[test]
    fn mixer_sums_overlaps_without_steps_and_limits() {
        // Two cues 30 ms apart: the first keeps playing under the second.
        let alone = render(vec![(0, cue(100.0))], 6615);
        let both = render(vec![(0, cue(100.0)), (1323, cue(100.0))], 6615);
        assert_eq!(&alone[..1323], &both[..1323]);
        assert!(
            both[1323..2000]
                .iter()
                .zip(&alone[1323..2000])
                .any(|(a, b)| a != b)
        );
        let max_step = |x: &[f32]| {
            x.windows(2)
                .fold(0.0_f32, |m, w| m.max((w[1] - w[0]).abs()))
        };
        // A triangle at <=780 Hz and peak ~1.1 before limiting moves at most ~0.08 per sample.
        assert!(max_step(&both) < 0.09, "step={}", max_step(&both));
        // Six loud overlapping cues: four mix, two drop, output stays limited.
        let crowd = render((0..6).map(|i| (i * 10, cue(100.0))).collect(), 4410);
        assert!(peak(&crowd) <= LIMIT && peak(&crowd) > KNEE);
        assert!(crowd.iter().all(|x| x.is_finite()));
    }
    #[test]
    fn limiter_is_linear_below_the_knee_and_bounded() {
        assert_eq!(limit(0.5), 0.5);
        assert_eq!(limit(-0.6), -0.6);
        assert!(limit(0.7) < 0.7 && limit(0.7) > 0.68);
        assert!(limit(100.0) <= LIMIT && limit(-100.0) >= -LIMIT);
    }
    #[test]
    #[ignore = "real PulseAudio output, run explicitly with a monitor recording"]
    fn native_output_probe() {
        for _ in 0..8 {
            play(serde_json::json!({"gain":gain(91.0),"notes":[{"frequency":660,"delay":0,"duration":0.09,"level":0.14}]})).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
}
