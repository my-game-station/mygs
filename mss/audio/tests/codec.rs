use mss_audio::*;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

struct CountingAllocator;
thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_allocation() {
    let _ = ALLOCATIONS.try_with(|count| {
        if let Some(n) = count.get() {
            count.set(Some(n + 1));
        }
    });
}

// SAFETY: Allocation and deallocation use the same system allocator and layout.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_allocation();
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn pcm_encoding_allocates_only_the_output_packet() {
    for layout in [
        AudioLayout::Stereo,
        AudioLayout::Surround51,
        AudioLayout::Surround71,
    ] {
        for frame_ms in FRAME_MS {
            let mut encoder = OpusEncoder::for_stream(layout, frame_ms, false).unwrap();
            let mut reference = OpusEncoder::for_stream(layout, frame_ms, false).unwrap();
            let samples: Vec<i16> = (0..encoder.frame_samples())
                .map(|i| (i as i16).wrapping_mul(101))
                .collect();
            let pcm: Vec<u8> = samples
                .iter()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            let expected = reference.encode_samples(&samples).unwrap();

            ALLOCATIONS.set(Some(0));
            let packet = encoder.encode_pcm(&pcm);
            let allocations = ALLOCATIONS.replace(None);
            assert_eq!(packet.unwrap(), expected);
            assert_eq!(allocations, Some(1), "{layout:?}, {frame_ms} ms");
        }
    }
}

#[test]
fn pcm_decoding_allocates_only_the_output_packet() {
    for layout in [
        AudioLayout::Stereo,
        AudioLayout::Surround51,
        AudioLayout::Surround71,
    ] {
        for frame_ms in FRAME_MS {
            let mut encoder = OpusEncoder::for_stream(layout, frame_ms, false).unwrap();
            let mut decoder = OpusDecoder::for_stream(layout, frame_ms).unwrap();
            let mut reference = OpusDecoder::for_stream(layout, frame_ms).unwrap();
            let samples: Vec<i16> = (0..encoder.frame_samples())
                .map(|i| (i as i16).wrapping_mul(101))
                .collect();
            let packet = encoder.encode_samples(&samples).unwrap();
            let expected: Vec<u8> = reference
                .decode_samples(&packet)
                .unwrap()
                .into_iter()
                .flat_map(i16::to_le_bytes)
                .collect();

            ALLOCATIONS.set(Some(0));
            let pcm = decoder.decode_pcm(&packet);
            let allocations = ALLOCATIONS.replace(None);
            assert_eq!(pcm.unwrap(), expected);
            assert_eq!(allocations, Some(1), "{layout:?}, {frame_ms} ms");
        }
    }
}

const CHANNELS: usize = 2;
fn tone(frame: usize) -> Vec<i16> {
    (0..FRAME_SAMPLES)
        .map(|i| {
            let sample = frame * SAMPLES_PER_CHANNEL + i / CHANNELS;
            let frequency = if i % CHANNELS == 0 { 440.0 } else { 660.0 };
            ((sample as f64 * frequency * std::f64::consts::TAU / SAMPLE_RATE as f64).sin()
                * 12000.0) as i16
        })
        .collect()
}
#[test]
fn real_tone_has_bounded_packets_duration_and_signal_quality() {
    let mut encoder = OpusEncoder::new().unwrap();
    let mut decoder = OpusDecoder::new().unwrap();
    let mut source = vec![];
    let mut decoded = vec![];
    let mut total = 0;
    for frame in 0..200 {
        let pcm = tone(frame);
        source.extend_from_slice(&pcm);
        let packet = encoder.encode_samples(&pcm).unwrap();
        assert!(!packet.is_empty() && packet.len() <= MAX_OPUS_PACKET);
        total += packet.len();
        let output = decoder.decode_samples(&packet).unwrap();
        assert_eq!(output.len(), FRAME_SAMPLES);
        decoded.extend(output);
    }
    assert_eq!(decoded.len(), 200 * FRAME_SAMPLES);
    assert!(decoded.iter().any(|x| *x != 0));
    assert!(
        total < 24000,
        "one-second audio exceeded expected128kbps region: {total}bytes"
    );
    // Align exactly the encoder-reported algorithmic lookahead, exclude startup.
    let delay = encoder.lookahead_samples().unwrap() as usize * CHANNELS;
    let start = FRAME_SAMPLES * 10;
    let end = source.len() - delay;
    let mut signal = 0f64;
    let mut noise = 0f64;
    for i in start..end {
        let original = source[i] as f64;
        let error = original - decoded[i + delay] as f64;
        signal += original * original;
        noise += error * error;
    }
    let snr = 10.0 * (signal / noise).log10();
    eprintln!(
        "one-second tone packet bytes={total}, lookahead={}samples/channel, SNR={snr:.2}dB",
        delay / CHANNELS
    );
    assert!(snr > 15.0, "poor fixture fidelity: {snr}dB");
}
#[test]
fn validates_packet_and_pcm_bounds() {
    let mut encoder = OpusEncoder::new().unwrap();
    assert!(encoder.encode_pcm(&[0; FRAME_BYTES - 1]).is_err());
    assert!(encoder.encode_samples(&[0; FRAME_SAMPLES - 1]).is_err());
    let mut invalid = vec![0.0f32; FRAME_SAMPLES];
    invalid[0] = f32::NAN;
    assert!(encoder.encode_float(&invalid).is_err());
    invalid[0] = f32::INFINITY;
    assert!(encoder.encode_float(&invalid).is_err());
    invalid[0] = 2.0;
    assert!(encoder.encode_float(&invalid).is_err());
    let mut decoder = OpusDecoder::new().unwrap();
    assert!(decoder.decode_pcm(&[]).is_err());
    assert!(decoder.decode_pcm(&vec![0; MAX_OPUS_PACKET + 1]).is_err());
    assert!(decoder.decode_pcm(&[255]).is_err());
}
#[test]
fn missing_packets_conceal_briefly_then_silence_until_valid_audio() {
    let mut encoder = OpusEncoder::new().unwrap();
    let mut decoder = OpusDecoder::new().unwrap();
    for i in 0..10 {
        decoder
            .decode_pcm(&encoder.encode_samples(&tone(i)).unwrap())
            .unwrap();
    }
    for _ in 0..MAX_CONSECUTIVE_PLC {
        assert_eq!(decoder.conceal().unwrap().len(), FRAME_BYTES);
    }
    for _ in 0..40 {
        assert_eq!(decoder.conceal().unwrap(), vec![0; FRAME_BYTES]);
    }
    assert_eq!(
        decoder
            .decode_pcm(&encoder.encode_samples(&tone(50)).unwrap())
            .unwrap()
            .len(),
        FRAME_BYTES
    );
}
#[test]
fn reset_matches_fresh_session_and_does_not_leak_prior_tone() {
    let mut encoder = OpusEncoder::new().unwrap();
    let mut decoder = OpusDecoder::new().unwrap();
    for i in 0..8 {
        decoder
            .decode_pcm(&encoder.encode_samples(&tone(i)).unwrap())
            .unwrap();
    }
    encoder.reset().unwrap();
    decoder.reset().unwrap();
    let pcm = tone(0);
    let packet = encoder.encode_samples(&pcm).unwrap();
    let mut fresh_encoder = OpusEncoder::new().unwrap();
    assert_eq!(packet, fresh_encoder.encode_samples(&pcm).unwrap());
    let mut fresh_decoder = OpusDecoder::new().unwrap();
    assert_eq!(
        decoder.decode_pcm(&packet).unwrap(),
        fresh_decoder.decode_pcm(&packet).unwrap()
    );
    decoder.reset().unwrap();
    assert_eq!(decoder.conceal().unwrap(), vec![0; FRAME_BYTES]);
}

#[test]
fn native_contexts_can_move_but_are_used_exclusively_by_their_owner() {
    fn assert_send<T: Send>() {}
    assert_send::<OpusEncoder>();
    assert_send::<OpusDecoder>();
    assert!(OpusEncoder::with_bitrate(1).is_err());
    assert!(OpusEncoder::with_bitrate(999999).is_err());
    let mut foreign = opus::Encoder::new(
        SAMPLE_RATE,
        opus::Channels::Stereo,
        opus::Application::LowDelay,
    )
    .unwrap();
    let packet = foreign
        .encode_vec(&vec![0i16; 1920], MAX_OPUS_PACKET)
        .unwrap();
    assert!(
        OpusDecoder::new().unwrap().decode_pcm(&packet).is_err(),
        "20ms packet must not enter5ms receiver"
    );
}

fn layout_tone(layout: AudioLayout, frame: usize) -> Vec<i16> {
    let channels = layout.channels();
    (0..layout.frame_samples())
        .map(|i| {
            let sample = frame * SAMPLES_PER_CHANNEL + i / channels;
            let frequency = 220.0 * (1 + i % channels) as f64;
            ((sample as f64 * frequency * std::f64::consts::TAU / SAMPLE_RATE as f64).sin()
                * 12000.0) as i16
        })
        .collect()
}
#[test]
fn every_layout_round_trips_each_channel_to_its_own_place() {
    for layout in [
        AudioLayout::Stereo,
        AudioLayout::Surround51,
        AudioLayout::Surround71,
    ] {
        let channels = layout.channels();
        assert_eq!(AudioLayout::from_channels(channels as u8), Some(layout));
        assert_eq!(layout.frame_bytes(), 480 * channels);
        let mut encoder = OpusEncoder::for_layout(layout).unwrap();
        let mut decoder = OpusDecoder::for_layout(layout).unwrap();
        let delay = encoder.lookahead_samples().unwrap() as usize;
        let (mut source, mut decoded) = (vec![], vec![]);
        for frame in 0..100 {
            let pcm = layout_tone(layout, frame);
            let packet = encoder.encode_samples(&pcm).unwrap();
            // Constant bitrate: the per-layout packet size, well inside one datagram.
            assert!(
                packet.len() <= layout.bitrate() as usize / 1600 + 8,
                "{layout:?}"
            );
            let output = decoder.decode_samples(&packet).unwrap();
            assert_eq!(output.len(), layout.frame_samples());
            source.extend(pcm);
            decoded.extend(output);
        }
        // Each channel carries its own frequency: a swapped mapping fails this.
        for channel in 0..channels {
            let (mut signal, mut noise) = (0f64, 0f64);
            for n in SAMPLES_PER_CHANNEL * 10..SAMPLES_PER_CHANNEL * 100 - delay {
                let original = source[n * channels + channel] as f64;
                let error = original - decoded[(n + delay) * channels + channel] as f64;
                signal += original * original;
                noise += error * error;
            }
            let snr = 10.0 * (signal / noise).log10();
            assert!(snr > 12.0, "{layout:?} channel {channel}: {snr} dB");
        }
        assert_eq!(decoder.conceal().unwrap().len(), layout.frame_bytes());
        assert!(encoder.encode_samples(&vec![0; FRAME_SAMPLES + 2]).is_err());
    }
    assert_eq!(AudioLayout::from_channels(4), None);
}
#[test]
fn the_stereo_layout_is_the_encoder_it_always_was() {
    // The pre-layout stereo encoder, built by hand.
    let mut reference = opus::Encoder::new(
        SAMPLE_RATE,
        opus::Channels::Stereo,
        opus::Application::LowDelay,
    )
    .unwrap();
    reference.set_bitrate(opus::Bitrate::Bits(128_000)).unwrap();
    reference.set_vbr(false).unwrap();
    reference.set_dtx(false).unwrap();
    reference.set_complexity(5).unwrap();
    reference
        .set_force_channels(Some(opus::Channels::Stereo))
        .unwrap();
    reference
        .set_expert_frame_duration(opus::FrameSize::Ms5)
        .unwrap();
    reference.set_inband_fec(false).unwrap();
    let mut plain = OpusEncoder::new().unwrap();
    let mut layout = OpusEncoder::for_layout(AudioLayout::Stereo).unwrap();
    for frame in 0..50 {
        let pcm = tone(frame);
        let expected = reference.encode_vec(&pcm, MAX_OPUS_PACKET).unwrap();
        assert_eq!(plain.encode_samples(&pcm).unwrap(), expected);
        assert_eq!(layout.encode_samples(&pcm).unwrap(), expected);
    }
}
#[test]
fn both_frame_durations_round_trip_and_a_decoder_refuses_the_other() {
    for frame_ms in FRAME_MS {
        for layout in [AudioLayout::Stereo, AudioLayout::Surround51] {
            let mut encoder = OpusEncoder::for_stream(layout, frame_ms, false).unwrap();
            let mut decoder = OpusDecoder::for_stream(layout, frame_ms).unwrap();
            let bytes = samples_per_channel(frame_ms) * layout.channels() * 2;
            assert_eq!(
                (encoder.frame_bytes(), decoder.frame_bytes()),
                (bytes, bytes)
            );
            assert_eq!(decoder.frame_ns(), u64::from(frame_ms) * 1_000_000);
            let packet = encoder.encode_pcm(&vec![0; bytes]).unwrap();
            assert_eq!(
                opus::packet::get_nb_samples(&packet, SAMPLE_RATE).unwrap(),
                samples_per_channel(frame_ms)
            );
            assert_eq!(decoder.decode_pcm(&packet).unwrap().len(), bytes);
            assert_eq!(decoder.conceal().unwrap().len(), bytes);
            let other = 15 - frame_ms;
            assert!(
                OpusDecoder::for_stream(layout, other)
                    .unwrap()
                    .decode_pcm(&packet)
                    .is_err()
            );
            assert!(
                encoder
                    .encode_pcm(&vec![0; layout.frame_bytes() * 3])
                    .is_err()
            );
        }
    }
    assert!(OpusEncoder::for_stream(AudioLayout::Stereo, 20, false).is_err());
    assert!(OpusDecoder::for_stream(AudioLayout::Stereo, 20).is_err());
}
#[test]
fn surround_has_a_high_quality_row_and_stereo_keeps_its_rate() {
    use AudioLayout::*;
    assert_eq!(Stereo.high_quality_bitrate(), Stereo.bitrate());
    for layout in [Surround51, Surround71] {
        assert!(layout.high_quality_bitrate() > layout.bitrate());
        // A 10 ms high-quality packet still fits one Opus packet bound.
        assert!(layout.high_quality_bitrate() as usize / 800 <= MAX_OPUS_PACKET);
        let mut encoder = OpusEncoder::for_stream(layout, 10, true).unwrap();
        let packet = encoder.encode_pcm(&vec![0; encoder.frame_bytes()]).unwrap();
        assert!(packet.len() <= layout.high_quality_bitrate() as usize / 800 + 8);
    }
}

#[test]
fn ten_ms_opus_frames_stop_concealment_after_fifty_ms() {
    let mut encoder = OpusEncoder::for_stream(AudioLayout::Stereo, 10, false).unwrap();
    let mut decoder = OpusDecoder::for_stream(AudioLayout::Stereo, 10).unwrap();
    for frame in 0..8 {
        let pcm = [tone(frame * 2), tone(frame * 2 + 1)].concat();
        decoder
            .decode_samples(&encoder.encode_samples(&pcm).unwrap())
            .unwrap();
    }
    for _ in 0..5 {
        assert_eq!(decoder.conceal().unwrap().len(), decoder.frame_bytes());
    }
    assert!(decoder.conceal().unwrap().iter().all(|&byte| byte == 0));
}
