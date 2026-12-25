//! The speaker and haptics output of a raw-lane DualSense (`ControllerAudioOutput`): its
//! USB audio function, or over Bluetooth bounded PCM conversion and report pacing.
//! Report facts are from the owner fixtures; no reference implementation copied.
use super::hid_guard::HidAudioSender;
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
const SOURCE_FRAMES: usize = 512;
const BLOCK_BYTES: usize = SOURCE_FRAMES * 8;
const PACKET_BYTES: usize = 240 * 8;
const CAPACITY: usize = 4 * BLOCK_BYTES;
const TARGET_BYTES: usize = 2 * BLOCK_BYTES;
// Give the queue 500 ms above target before trimming, so brief bursts can drain.
const TRIM_SUSTAIN: Duration = Duration::from_millis(500);

#[derive(Default)]
struct PcmBuffer {
    bytes: VecDeque<u8>,
}
impl PcmBuffer {
    fn push(&mut self, pcm: &[u8]) -> u64 {
        let mut dropped = 0;
        while self.bytes.len() + pcm.len() > CAPACITY {
            self.bytes.drain(..BLOCK_BYTES);
            dropped += 1;
        }
        self.bytes.extend(pcm);
        dropped
    }
    fn pull(&mut self) -> Option<Vec<u8>> {
        (self.bytes.len() >= BLOCK_BYTES).then(|| self.bytes.drain(..BLOCK_BYTES).collect())
    }
}

const FIR_TAPS: usize = 63;
struct Haptics {
    taps: [f32; FIR_TAPS],
    history: [[f32; 2]; FIR_TAPS],
    cursor: usize,
}
impl Default for Haptics {
    fn default() -> Self {
        let mut taps = [0.; FIR_TAPS];
        // Hann-windowed sinc at 1 kHz, below the 1.5 kHz actuator Nyquist limit.
        for (i, tap) in taps.iter_mut().enumerate() {
            let x = i as f32 - (FIR_TAPS / 2) as f32;
            let a = std::f32::consts::TAU * 1000. / 48000.;
            let sinc = if x == 0. {
                a / std::f32::consts::PI
            } else {
                (a * x).sin() / (std::f32::consts::PI * x)
            };
            let window =
                0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (FIR_TAPS - 1) as f32).cos();
            *tap = sinc * window;
        }
        let sum: f32 = taps.iter().sum();
        for tap in &mut taps {
            *tap /= sum;
        }
        Self {
            taps,
            history: [[0.; 2]; FIR_TAPS],
            cursor: 0,
        }
    }
}
impl Haptics {
    fn convert(&mut self, pcm: &[u8]) -> [i8; 64] {
        let mut result = [0; 64];
        for (i, frame) in pcm.as_chunks::<8>().0.iter().enumerate() {
            self.history[self.cursor] = [sample(frame, 2) as f32, sample(frame, 3) as f32];
            if i % 16 == 15 {
                for channel in 0..2 {
                    let value: f32 = self
                        .taps
                        .iter()
                        .enumerate()
                        .map(|(j, tap)| {
                            self.history[(self.cursor + FIR_TAPS - j) % FIR_TAPS][channel] * tap
                        })
                        .sum();
                    result[(i / 16) * 2 + channel] =
                        (value / 256.).round().clamp(-128., 127.) as i8;
                }
            }
            self.cursor = (self.cursor + 1) % FIR_TAPS;
        }
        result
    }
    fn clear(&mut self) {
        self.history.fill([0.; 2]);
    }
}
fn sample(pcm: &[u8], channel: usize) -> i16 {
    i16::from_le_bytes([pcm[channel * 2], pcm[channel * 2 + 1]])
}
fn speaker_samples(pcm: &[u8]) -> [i16; 960] {
    let mut output = [0; 960];
    // Consume the entire 512-frame source interval for every 480-frame packet.
    // Keeping the excess 32 frames instead would build an unbounded speaker delay.
    for i in 0..480 {
        let position = i * SOURCE_FRAMES;
        let index = position / 480;
        let fraction = (position % 480) as f32 / 480.;
        for channel in 0..2 {
            let a = sample(&pcm[index * 8..], channel) as f32;
            let b = sample(&pcm[(index + 1).min(511) * 8..], channel) as f32;
            output[i * 2 + channel] = (a + (b - a) * fraction).round() as i16;
        }
    }
    output
}
fn deadline_offset(tick: u64) -> Duration {
    Duration::from_nanos(tick * 32_000_000 / 3)
}
#[derive(Default)]
struct ReportBuilder {
    counter: u8,
    speaker_ready: bool,
    speaker_disabled: bool,
    haptics: Haptics,
}
impl ReportBuilder {
    fn disable_speaker(&mut self, error: anyhow::Error) {
        if !self.speaker_disabled {
            mygs_library::log::line(
                "controller-audio",
                &format!("Bluetooth speaker disabled; HD haptics retained: {error:#}"),
            );
            self.speaker_disabled = true;
        }
    }
    fn report(
        &mut self,
        pcm: Option<&[u8]>,
        mut init: impl FnMut(&[u8]) -> Result<bool>,
        mut encode: impl FnMut(&[i16]) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let haptics = match pcm {
            Some(pcm) => self.haptics.convert(pcm),
            None => {
                self.haptics.clear();
                [0; 64]
            }
        };
        let mut speaker = None;
        if let Some(pcm) = pcm.filter(|_| !self.speaker_disabled) {
            let samples = speaker_samples(pcm);
            if samples.iter().any(|&s| s != 0) {
                if !self.speaker_ready {
                    let mut state = [0; 48];
                    state[0] = 2;
                    state[1] = 0xa0;
                    state[6] = 0x64;
                    state[8] = 0x30;
                    match init(&state) {
                        Ok(accepted) => self.speaker_ready = accepted,
                        Err(error) => self.disable_speaker(error),
                    }
                }
                if self.speaker_ready && !self.speaker_disabled {
                    match encode(&samples) {
                        Ok(packet) if (1..=200).contains(&packet.len()) => speaker = Some(packet),
                        Ok(_) => self.disable_speaker(anyhow::anyhow!(
                            "invalid controller speaker packet size"
                        )),
                        Err(error) => self.disable_speaker(error),
                    }
                }
            }
        }
        let report =
            myinput::dualsense_bt::audio_report(0, self.counter, &haptics, speaker.as_deref())?;
        self.counter = self.counter.wrapping_add(1);
        Ok(report)
    }
}

/// One set per playback session, retained across USB/Bluetooth sink replacements.
#[derive(Default)]
pub struct AudioStats {
    sent: AtomicU64,
    silence: AtomicU64,
    dropped: AtomicU64,
    workers: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}
impl AudioStats {
    pub async fn finish(&self) {
        let workers = std::mem::take(&mut *self.workers.lock().unwrap());
        if workers.is_empty() {
            return;
        }
        for worker in workers {
            let _ = worker.await;
        }
        mygs_library::log::line(
            "controller-audio",
            &format!(
                "Bluetooth session sent={} silence={} dropped={}",
                self.sent.load(Ordering::Relaxed),
                self.silence.load(Ordering::Relaxed),
                self.dropped.load(Ordering::Relaxed)
            ),
        );
    }
}
struct Shared {
    pcm: Mutex<PcmBuffer>,
    stopped: AtomicBool,
}
/// Only the producer lives in media receive. Conversion, Opus and pacing run on its worker.
pub struct BluetoothAudio {
    shared: Arc<Shared>,
    stats: Arc<AudioStats>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl BluetoothAudio {
    pub fn start(sender: HidAudioSender, stats: Arc<AudioStats>) -> Result<Self> {
        let shared = Arc::new(Shared {
            pcm: Mutex::new(PcmBuffer::default()),
            stopped: AtomicBool::new(false),
        });
        let (work, counters) = (shared.clone(), stats.clone());
        let worker = std::thread::Builder::new()
            .name("mygs-controller-audio".into())
            .spawn(move || {
                if let Err(error) = run_worker(&work, &counters, &sender) {
                    mygs_library::log::line(
                        "controller-audio",
                        &format!("Bluetooth audio worker stopped: {error:#}"),
                    );
                }
                work.stopped.store(true, Ordering::Release);
            })
            .context("start Bluetooth controller audio worker")?;
        Ok(Self {
            shared,
            stats,
            worker: Some(worker),
        })
    }
    fn push(&self, pcm: &[u8]) -> Result<()> {
        ensure!(
            pcm.len() == PACKET_BYTES,
            "controller audio requires 240 S16LE four-channel frames"
        );
        if self.shared.stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        // This producer runs on media receive, separately from the input tick.
        // Only bounded byte copies/drains hold this lock, never conversion or pacing.
        // Brief contention must not discard otherwise healthy source audio.
        let dropped = self.shared.pcm.lock().unwrap().push(pcm);
        self.stats.dropped.fetch_add(dropped, Ordering::Relaxed);
        Ok(())
    }
}
fn account_report(stats: &AudioStats, dry: bool, result: Result<bool>) -> Result<()> {
    if dry {
        stats.silence.fetch_add(1, Ordering::Relaxed);
    }
    if result? {
        stats.sent.fetch_add(1, Ordering::Relaxed);
    } else {
        stats.dropped.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}
fn pull_pcm(
    queue: &Mutex<PcmBuffer>,
    stats: &AudioStats,
    above_target_since: &mut Option<Duration>,
    elapsed: Duration,
) -> Option<Vec<u8>> {
    let mut pcm = queue.lock().unwrap();
    // Sample before each scheduled pull so the timer compares the same point in each tick.
    let trim = if pcm.bytes.len() > TARGET_BYTES {
        elapsed - *above_target_since.get_or_insert(elapsed) >= TRIM_SUSTAIN
    } else {
        *above_target_since = None;
        false
    };
    if trim {
        pcm.bytes.drain(..BLOCK_BYTES);
        *above_target_since = None;
    }
    let block = pcm.pull();
    drop(pcm);
    if trim {
        stats.dropped.fetch_add(1, Ordering::Relaxed);
    }
    block
}
fn run_worker(shared: &Shared, stats: &AudioStats, sender: &HidAudioSender) -> Result<()> {
    let mut builder = ReportBuilder::default();
    let mut opus = match mss_audio::ControllerOpusEncoder::new() {
        Ok(opus) => Some(opus),
        Err(error) => {
            builder.disable_speaker(error);
            None
        }
    };
    let origin = Instant::now();
    let mut tick = 1;
    let mut above_target_since = None;
    loop {
        if shared.stopped.load(Ordering::Acquire) {
            break;
        }
        let deadline = origin + deadline_offset(tick);
        let now = Instant::now();
        if now < deadline {
            std::thread::park_timeout(deadline - now);
            continue;
        }
        let pcm = pull_pcm(&shared.pcm, stats, &mut above_target_since, now - origin);
        let report = builder.report(
            pcm.as_deref(),
            |state| sender.try_send_state(state),
            |samples| {
                opus.as_mut()
                    .context("controller speaker encoder unavailable")?
                    .encode_samples(samples)
            },
        )?;
        if shared.stopped.load(Ordering::Acquire) {
            break;
        }
        account_report(stats, pcm.is_none(), sender.try_send(&report))?;
        tick += 1;
        // Absolute source clock; after a stall do not burst old reports back-to-back.
        while origin + deadline_offset(tick) <= Instant::now() {
            tick += 1;
        }
    }
    Ok(())
}
impl Drop for BluetoothAudio {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let cleanup = tokio::task::spawn_blocking(move || {
                let _ = worker.join();
            });
            let mut workers = self.stats.workers.lock().unwrap();
            workers.retain(|worker| !worker.is_finished());
            workers.push(cleanup);
        }
    }
}
/// A Bluetooth writer exists only while the host has seated the raw lane.
pub fn controller_audio_bus(
    bus: Option<myinput::rawhid::DualSenseBus>,
    raw_ready: bool,
) -> Option<myinput::rawhid::DualSenseBus> {
    if bus == Some(myinput::rawhid::DualSenseBus::Bluetooth) && !raw_ready {
        None
    } else {
        bus
    }
}
/// Where a raw-lane DualSense's PCM goes; replaced as one value when its bus changes.
pub enum ControllerAudioOutput {
    Usb(mss_player::ControllerSpeaker),
    Bluetooth(BluetoothAudio),
}
impl ControllerAudioOutput {
    pub fn push(&self, pcm: &[u8]) -> Result<()> {
        match self {
            Self::Usb(speaker) => speaker.push(pcm),
            Self::Bluetooth(worker) => worker.push(pcm),
        }
    }
    pub fn take_clears(&self) -> Option<u32> {
        match self {
            Self::Usb(speaker) => Some(speaker.take_clears()),
            Self::Bluetooth(_) => None,
        }
    }
}
/// USB audio appears after the pad's HID, on hotplug and reconnect alike: the speaker
/// opens on the first of ten tries, 500 ms after the bus change and then a second apart.
#[derive(Default)]
pub struct UsbSpeakerRetry(Option<(Instant, u8)>);
impl UsbSpeakerRetry {
    pub fn start(&mut self, now: Instant) {
        self.0 = Some((now + Duration::from_millis(500), 10));
    }
    pub fn stop(&mut self) {
        self.0 = None;
    }
    /// A due try: what `open` opened, or None. The last failure is logged.
    pub fn poll<T>(&mut self, now: Instant, open: impl FnOnce() -> Result<T>) -> Option<T> {
        let (_, tries) = self.0.filter(|(due, _)| now >= *due)?;
        match open() {
            Ok(opened) => {
                self.0 = None;
                Some(opened)
            }
            Err(error) => {
                self.0 = (tries > 1).then(|| (now + Duration::from_secs(1), tries - 1));
                if self.0.is_none() {
                    mygs_library::log::line(
                        "controller-audio",
                        &format!("controller audio unavailable: {error:#}"),
                    );
                }
                None
            }
        }
    }
}
/// The speaker and haptics output of the raw-lane DualSense on `bus`. A failure is logged
/// and the pad plays without them. USB opens SDL audio: call it on the SDL thread.
pub fn open_speaker(
    bus: Option<myinput::rawhid::DualSenseBus>,
    client: &mut super::native_client::NativeClient,
    stats: &Arc<AudioStats>,
) -> Option<ControllerAudioOutput> {
    let opened = match bus? {
        myinput::rawhid::DualSenseBus::Bluetooth => {
            BluetoothAudio::start(client.audio_sender()?, stats.clone())
                .map(ControllerAudioOutput::Bluetooth)
        }
        myinput::rawhid::DualSenseBus::Usb => {
            mss_player::ControllerSpeaker::open().map(ControllerAudioOutput::Usb)
        }
    };
    opened
        .map_err(|error| {
            mygs_library::log::line(
                "controller-audio",
                &format!("controller audio unavailable: {error:#}"),
            )
        })
        .ok()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usb_speaker_opens_on_a_later_try_and_gives_up_after_ten() {
        let start = Instant::now();
        let mut retry = UsbSpeakerRetry::default();
        assert_eq!(retry.poll(start, || Ok(1)), None, "not started");
        retry.start(start);
        assert_eq!(retry.poll(start, || Ok(1)), None, "not due yet");
        let mut at = start + Duration::from_millis(500);
        assert_eq!(
            retry.poll(at, || Err::<u8, _>(anyhow::anyhow!("no device"))),
            None
        );
        at += Duration::from_secs(1);
        assert_eq!(retry.poll(at, || Ok(2)), Some(2), "audio appeared late");
        assert_eq!(
            retry.poll(at + Duration::from_secs(5), || Ok(3)),
            None,
            "done"
        );
        retry.start(at);
        for _ in 0..10 {
            at += Duration::from_secs(1);
            assert_eq!(
                retry.poll(at, || Err::<u8, _>(anyhow::anyhow!("no device"))),
                None
            );
        }
        assert_eq!(
            retry.poll(at + Duration::from_secs(1), || Ok(4)),
            None,
            "gave up"
        );
    }
    #[test]
    fn bluetooth_audio_is_absent_while_waiting_or_falling_back_to_typed() {
        use myinput::rawhid::DualSenseBus::{Bluetooth, Usb};
        assert_eq!(controller_audio_bus(Some(Bluetooth), false), None);
        assert_eq!(controller_audio_bus(Some(Bluetooth), true), Some(Bluetooth));
        assert_eq!(controller_audio_bus(None, true), None);
        assert_eq!(controller_audio_bus(Some(Usb), false), Some(Usb));
    }
    #[test]
    fn delivery_counts_silence_full_queue_and_propagates_closed_guard() {
        let stats = AudioStats::default();
        account_report(&stats, true, Ok(true)).unwrap();
        account_report(&stats, false, Ok(false)).unwrap();
        assert!(account_report(&stats, false, Err(anyhow::anyhow!("closed guard"))).is_err());
        assert_eq!(stats.sent.load(Ordering::Relaxed), 1);
        assert_eq!(stats.silence.load(Ordering::Relaxed), 1);
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn media_producer_keeps_contended_source_packets_and_counts_only_real_overflow() {
        let stats = Arc::new(AudioStats::default());
        let shared = Arc::new(Shared {
            pcm: Mutex::new(PcmBuffer::default()),
            stopped: AtomicBool::new(false),
        });
        let audio = BluetoothAudio {
            shared: shared.clone(),
            stats: stats.clone(),
            worker: None,
        };
        assert!(audio.push(&[0; 8]).is_err());
        let packet = [7; PACKET_BYTES];
        std::thread::scope(|threads| {
            let held = shared.pcm.lock().unwrap();
            let (started, receive_started) = std::sync::mpsc::channel();
            let (finished, receive_finished) = std::sync::mpsc::channel();
            let audio = &audio;
            let producer = threads.spawn(move || {
                started.send(()).unwrap();
                audio.push(&packet).unwrap();
                finished.send(()).unwrap();
            });
            receive_started.recv().unwrap();
            // Let push encounter a brief worker-owned buffer section. A try_lock
            // implementation finishes here by losing the packet; the correct push
            // completes after this section. Assert the actual stored bytes below.
            let _ = receive_finished.recv_timeout(Duration::from_millis(20));
            drop(held);
            producer.join().unwrap();
        });
        assert_eq!(
            shared
                .pcm
                .lock()
                .unwrap()
                .bytes
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            packet
        );
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 0);
        for _ in 0..8 {
            audio.push(&packet).unwrap();
        }
        assert_eq!(
            shared.pcm.lock().unwrap().bytes.len(),
            9 * PACKET_BYTES - BLOCK_BYTES
        );
        assert!(shared.pcm.lock().unwrap().bytes.len() <= CAPACITY);
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 1);
    }
    #[tokio::test]
    async fn latest_sink_replacements_stop_and_join_all_workers_before_session_stats() {
        fn sink(
            stats: &Arc<AudioStats>,
        ) -> (Arc<ControllerAudioOutput>, Arc<Shared>, Arc<AtomicBool>) {
            let shared = Arc::new(Shared {
                pcm: Mutex::new(PcmBuffer::default()),
                stopped: AtomicBool::new(false),
            });
            let finished = Arc::new(AtomicBool::new(false));
            let (work, done) = (shared.clone(), finished.clone());
            let worker = std::thread::spawn(move || {
                while !work.stopped.load(Ordering::Acquire) {
                    std::thread::park();
                }
                done.store(true, Ordering::Release);
            });
            (
                Arc::new(ControllerAudioOutput::Bluetooth(BluetoothAudio {
                    shared: shared.clone(),
                    stats: stats.clone(),
                    worker: Some(worker),
                })),
                shared,
                finished,
            )
        }
        let stats = Arc::new(AudioStats::default());
        let (first, first_shared, first_done) = sink(&stats);
        let (second, second_shared, second_done) = sink(&stats);
        let (latest, receiver) = tokio::sync::watch::channel(Some(first));
        latest.send_replace(Some(second));
        assert!(first_shared.stopped.load(Ordering::Acquire));
        assert!(!second_shared.stopped.load(Ordering::Acquire));
        assert_eq!(stats.workers.lock().unwrap().len(), 1);
        while !stats.workers.lock().unwrap()[0].is_finished() {
            tokio::task::yield_now().await;
        }
        latest.send_replace(None);
        assert_eq!(
            stats.workers.lock().unwrap().len(),
            1,
            "completed cleanup is reclaimed on replacement"
        );
        assert!(second_shared.stopped.load(Ordering::Acquire));
        assert!(receiver.borrow().is_none());
        stats.finish().await;
        assert!(first_done.load(Ordering::Acquire));
        assert!(second_done.load(Ordering::Acquire));
        assert!(stats.workers.lock().unwrap().is_empty());
    }
    fn block(front: i16, rear: i16) -> Vec<u8> {
        [front, -front, rear, -rear]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .cycle()
            .take(BLOCK_BYTES)
            .collect()
    }
    #[test]
    fn full_pcm_buffer_drops_the_oldest_report_and_never_grows() {
        let mut queue = PcmBuffer::default();
        for i in 1..=4 {
            assert_eq!(queue.push(&block(i, i)), 0);
        }
        assert_eq!(queue.push(&block(5, 5)), 1);
        assert_eq!(queue.bytes.len(), CAPACITY);
        for expected in 2..=5 {
            assert_eq!(queue.pull().unwrap(), block(expected, expected));
        }
        assert!(queue.pull().is_none());
    }
    #[test]
    fn haptics_preserve_200_hz_and_attenuate_2khz_before_decimation() {
        fn render(hz: f32) -> Vec<f32> {
            let mut filter = Haptics::default();
            let mut result = vec![];
            for n in 0..100 {
                let pcm: Vec<u8> = (0..SOURCE_FRAMES)
                    .flat_map(|i| {
                        let sample = (((n * SOURCE_FRAMES + i) as f32 * hz * std::f32::consts::TAU
                            / 48000.)
                            .sin()
                            * 24000.) as i16;
                        [0, 0, sample, -sample]
                            .into_iter()
                            .flat_map(i16::to_le_bytes)
                    })
                    .collect();
                let out = filter.convert(&pcm);
                assert!(
                    out.as_chunks::<2>()
                        .0
                        .iter()
                        .all(|s| (s[0] as i16 + s[1] as i16).abs() <= 1)
                );
                result.extend(out.as_chunks::<2>().0.iter().map(|s| s[0] as f32));
            }
            result[100..].to_vec()
        }
        let low = render(200.);
        let high = render(2000.);
        let rms = |samples: &[f32]| {
            (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt()
        };
        assert!(rms(&low) > 50.);
        assert!(rms(&high) < rms(&low) * 0.15);
        let crossings = low.windows(2).filter(|w| w[0] <= 0. && w[1] > 0.).count();
        let hz = crossings as f32 * 3000. / low.len() as f32;
        assert!((hz - 200.).abs() < 2., "got {hz} Hz");
    }
    #[test]
    fn front_channels_resample_512_to_480_without_rear_channel_leakage() {
        let pcm: Vec<_> = (0..512i16)
            .flat_map(|i| {
                [i * 40, -i * 40, i16::MAX, i16::MIN]
                    .into_iter()
                    .flat_map(i16::to_le_bytes)
            })
            .collect();
        let samples = speaker_samples(&pcm);
        assert_eq!(samples.len(), 960);
        for i in 0..480 {
            let expected = (i as f32 * 512. / 480. * 40.).round() as i16;
            assert!((samples[i * 2] - expected).abs() <= 1);
            assert_eq!(samples[i * 2], -samples[i * 2 + 1]);
        }
    }
    #[test]
    fn absolute_clock_and_source_consumption_have_no_backlog_after_64_seconds() {
        let mut queue = PcmBuffer::default();
        let packet = vec![1; 240 * 8];
        let mut packets = 0u64;
        let mut reports = 0u64;
        for tick in 1..=6000u64 {
            let at = deadline_offset(tick);
            while Duration::from_millis(packets * 5) < at {
                assert_eq!(queue.push(&packet), 0);
                packets += 1;
            }
            assert!(queue.pull().is_some(), "dry at tick {tick}");
            reports += 1;
            assert!(queue.bytes.len() < BLOCK_BYTES);
        }
        assert_eq!(deadline_offset(6000), Duration::from_secs(64));
        assert_eq!(packets * 240, reports * 512);
        assert!(queue.bytes.is_empty());
    }
    #[test]
    fn perfectly_timed_pcm_never_trims_for_sixty_seconds() {
        let queue = Mutex::new(PcmBuffer::default());
        let stats = AudioStats::default();
        let mut above_target_since = None;
        let mut next_packet = Duration::ZERO;
        let packet = [1; PACKET_BYTES];
        for tick in 1..=5625 {
            let at = deadline_offset(tick);
            while next_packet < at {
                assert_eq!(queue.lock().unwrap().push(&packet), 0);
                next_packet += Duration::from_millis(5);
            }
            assert!(pull_pcm(&queue, &stats, &mut above_target_since, at).is_some());
        }
        assert_eq!(deadline_offset(5625), Duration::from_secs(60));
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn pcm_trims_after_a_forty_millisecond_producer_stall() {
        let queue = Mutex::new(PcmBuffer::default());
        let stats = AudioStats::default();
        let mut above_target_since = None;
        let mut next_packet = Duration::ZERO;
        let packet = [1; PACKET_BYTES];
        let stall = Duration::from_millis(130)..Duration::from_millis(170);
        let recovery_deadline = stall.end + Duration::from_secs(1);
        let mut overflow = 0;
        let mut dry = 0;
        for tick in 1..=125 {
            let at = deadline_offset(tick);
            // Deliver the held 5 ms packets together once the stall ends.
            while next_packet < at && (!stall.contains(&next_packet) || at >= stall.end) {
                overflow += queue.lock().unwrap().push(&packet);
                next_packet += Duration::from_millis(5);
            }
            if pull_pcm(&queue, &stats, &mut above_target_since, at).is_none() {
                assert!(stall.contains(&at));
                dry += 1;
            }
            if at >= recovery_deadline {
                assert!(
                    queue.lock().unwrap().bytes.len() <= 2 * BLOCK_BYTES,
                    "PCM backlog persisted at {at:?}"
                );
            }
        }
        assert!(dry > 0);
        assert_eq!(overflow, 1);
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn brief_pcm_backlogs_do_not_accumulate_toward_a_trim() {
        let queue = Mutex::new(PcmBuffer::default());
        let stats = AudioStats::default();
        let mut above_target_since = None;
        let chunk = block(1, 1);
        // Two roughly 320 ms runs above target, each followed by a tick at target.
        for (start, end) in [(1, 31), (32, 62)] {
            for tick in start..end {
                let mut pcm = queue.lock().unwrap();
                while pcm.bytes.len() < 3 * BLOCK_BYTES {
                    assert_eq!(pcm.push(&chunk), 0);
                }
                drop(pcm);
                assert!(
                    pull_pcm(
                        &queue,
                        &stats,
                        &mut above_target_since,
                        deadline_offset(tick)
                    )
                    .is_some()
                );
            }
            assert_eq!(queue.lock().unwrap().bytes.len(), 2 * BLOCK_BYTES);
            assert!(
                pull_pcm(
                    &queue,
                    &stats,
                    &mut above_target_since,
                    deadline_offset(end)
                )
                .is_some()
            );
        }
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn dry_and_silent_speaker_reports_keep_zero_or_live_haptics() {
        let mut builder = ReportBuilder::default();
        let report = builder
            .report(None, |_| panic!("dry init"), |_| panic!("dry encode"))
            .unwrap();
        assert_eq!(report[0], 0x32);
        assert_eq!(&report[10..74], &[0; 64]);
        let report = builder
            .report(
                Some(&block(0, 24000)),
                |_| panic!("silent init"),
                |_| panic!("silent encode"),
            )
            .unwrap();
        assert_eq!(report[0], 0x32);
        assert!(report[10..74].iter().any(|&x| x != 0));
    }
    #[test]
    fn speaker_initialization_retries_full_queue_and_precedes_first_speaker_report() {
        let mut builder = ReportBuilder::default();
        let pcm = block(4000, 16000);
        let report = builder
            .report(
                Some(&pcm),
                |state| {
                    assert_eq!(state.len(), 48);
                    assert_eq!(
                        (state[0], state[1], state[6], state[8]),
                        (2, 0xa0, 0x64, 0x30)
                    );
                    Ok(false)
                },
                |_| panic!("encode before state accepted"),
            )
            .unwrap();
        assert_eq!(report[0], 0x32);
        let mut accepted = false;
        let report = builder
            .report(
                Some(&pcm),
                |_| {
                    accepted = true;
                    Ok(true)
                },
                |_| Ok(vec![42; 200]),
            )
            .unwrap();
        assert!(accepted);
        assert_eq!(report[0], 0x36);
        builder
            .report(
                Some(&pcm),
                |_| panic!("one initialization only"),
                |_| Ok(vec![42; 200]),
            )
            .unwrap();
        myinput::dualsense_bt::validate_audio_report(&report).unwrap();
    }
    #[test]
    fn speaker_encode_or_init_failure_disables_only_speaker_and_preserves_hd_haptics() {
        for init_fails in [false, true] {
            let mut builder = ReportBuilder::default();
            let pcm = block(4000, 16000);
            let report = builder
                .report(
                    Some(&pcm),
                    |_| {
                        if init_fails {
                            anyhow::bail!("state failed")
                        } else {
                            Ok(true)
                        }
                    },
                    |_| anyhow::bail!("encode failed"),
                )
                .unwrap();
            assert_eq!(report[0], 0x32);
            assert!(report[10..74].iter().any(|&x| x != 0));
            let report = builder
                .report(
                    Some(&pcm),
                    |_| panic!("retry failed init"),
                    |_| panic!("retry failed encode"),
                )
                .unwrap();
            assert_eq!(report[0], 0x32);
            assert!(report[10..74].iter().any(|&x| x != 0));
        }
    }
}
