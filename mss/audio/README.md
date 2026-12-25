# MyGS low-delay audio codec

Independent MIT MyGS code. Codec dependency: `opus` 0.4.0 safe Rust wrapper
(MIT/Apache-2.0 choice), `opusic-sys` 0.7.6 (BSD-3-Clause) and its bundled
libopus 1.6.1 (BSD). No Sunshine/Moonlight implementation is copied. The native
codec is a permissive external dependency, not claimed as MIT-authored MyGS code.
Exact third-party notices are retained in THIRD_PARTY_NOTICES.md.

Primary references:

- https://docs.rs/opus/0.4.0/opus/
- https://docs.rs/opusic-sys/0.7.6/opusic_sys/
- https://opus-codec.org/docs/opus_api-1.5/group__opus__encoder.html
- https://opus-codec.org/docs/opus_api-1.5/group__opus__decoder.html

## Transport contract

48 kHz, interleaved S16LE. Stereo by default; 5.1 and 7.1 (`AudioLayout`, WAVE channel order,
Opus multistream) when both ends take it. Frames of 5 ms (240 samples per channel), or 10 ms
when the stream negotiates `audio-frame-v1` (`FRAME_MS`). The encoder is restricted-low-delay
CBR, complexity 5, no DTX or codec in-band FEC: 128 kbps stereo, 256 kbps 5.1, 450 kbps 7.1,
and 512 and 640 kbps surround on a fast receiver from a 50 Mbps video bitrate. External network
parity and ordering remain transport concerns. Maximum accepted Opus packet is 1000 bytes;
a packet whose duration differs from the stream's frame is rejected.

`AudioCodec` also names `ac3` and `eac3`: Dolby Digital 5.1 bitstreams (32 ms frames) for a
receiver that lists them in `audio_passthrough`. Separate codecs: `ControllerOpusEncoder`
(10 ms stereo for the DualSense speaker) and `MicrophoneEncoder` / `MicrophoneDecoder`
(mono 20 ms, client to host).

API:

- `AudioCodec::{RawPcm, Opus, Ac3, Eac3}` serializes as `raw_pcm` / `opus` / `ac3` / `eac3`.
  Its enum default is RawPcm for compatibility with old profile/peer fields.
- `OpusEncoder::new()`, `with_bitrate(64000..=256000)`, `for_layout(layout)` or
  `for_stream(layout, frame_ms, high_quality)`.
- `encode_pcm(&[u8]) -> Result<Vec<u8>>`, `encode_samples(&[i16])`, `encode_float(&[f32])`:
  exactly one frame (`frame_bytes()` / `frame_samples()`; 960 bytes for 5 ms stereo).
- `lookahead_samples()`: native reported algorithmic delay per channel; not an
  end-to-end latency estimate.
- `OpusDecoder::new()`, `for_layout`, `for_stream(layout, frame_ms)`; `decode_pcm` and
  `decode_samples` return exactly one frame.
- `conceal()` renders one missing packet. At most ten consecutive packets
  use Opus PLC; after that the decoder resets once and emits silence until valid
  audio returns. Callers must separately cap remote sequence gaps before looping.
- `reset()` on either object resets codec history for a fresh attachment.

Codec objects are Send but require exclusive access for all operations. Do not share
one native codec state across streams. Use one pair per attachment; session epochs,
frame ordering, timestamps, gap accounting, and playback scheduling are external.
This crate does not change the raw PCM capture/playback API or require Opus adoption.

## Build and validation

`cargo test -p mss-audio` and `cargo clippy -p mss-audio --all-targets -- -D warnings`.
Vendored libopus builds with CMake and a C compiler; pregenerated bindings avoid a
bindgen/libclang build dependency. Native Linux build and tests pass.

The selected opusic-sys build script supports Android NDK CMake cross compilation:
export ANDROID_NDK_HOME and ANDROID_PLATFORM=android-26 alongside the existing
per-target Cargo linker/CC variables. It derives ANDROID_ABI from Cargo TARGET.
Android .so/APK integration must be validated separately before advertising Opus.

Real Linux fixture: one second of stereo 440/660-Hz sine audio encoded into 16000
packet payload bytes and decoded into the original duration. Native lookahead was
120 samples/channel; aligned fixture SNR was 36.69 dB. This is a repeatable fixture
result, not a claim about arbitrary game audio quality or system/network latency.
Tests also cover malformed/oversized packets, wrong packet duration, PCM length,
nonfinite floats, bounded PLC/silence, reset independence, and Send ownership.
