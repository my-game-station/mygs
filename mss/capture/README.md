# Native clocked capture (experimental)

Independent MIT Rust code using official GStreamer Rust bindings0.25 (MIT OR
Apache-2.0). Native GStreamer/plugins are separately licensed runtime dependencies.
This is a capture implementation and diagnostic facility, not a claim of completed
physical A/V synchronization. The ready-frame producer passed bounded nonperiodic
source-marker checks, including actual NVIDIA network and Android emulator runs;
physical presentation/speaker acceptance remains separate.

## Where things are

The sections below describe the strict PipeWire capture of plain Gamescope. The other capture
paths of the [streaming guide](../../docs/streaming/README.md#capture)
live in:

| File | What |
| --- | --- |
| `gpu_capture.rs`, `gpu_import.c` | Gamescope GPU: BGRx DMA-BUF import, CUDA conversion, NVENC; VA surface import on Intel and AMD |
| `metrics_feed.rs`, `feed_cuda.c` | Native feed: frames from the Vulkan layer, the OpenGL library or an extension game |
| `layer_tests.rs`, `layer_tests/` | Ignored hardware tests of the Vulkan layer and OpenGL library |
| `linear_p010.rs`, `va_p010.c`, `va_hdr10.c` | Gamescope P010 HDR import on VA |
| `nvenc_direct.rs` | Direct NVENC encoder (`hosting.nvenc_backend = direct`) |
| `encoders.rs`, `mode_probe.rs` | Encoder elements and rate control; the encoder probe |
| `still_frames.rs` | `hosting.min_frame_rate` on still screens |
| `controller_audio.rs` | The virtual DualSense audio sink |
| `desktop_source.rs` | The host's own screen through XDG ScreenCast |

## API

`ClockedCapture::start(&VideoSource,&VideoConfig,audio_server,audio_sink)` creates one
native pipeline with an explicit GstSystemClock. Owned PipeWire sources run that
pipeline in the sibling `capture-station` binary, built with
`cargo build -p mygs-host --bins`. The host retains the private graph and original
connected FD until the helper exits. Internal bounded pipe framing forwards exact
AU/PCM bytes and source PTS; it is not a network source-selection interface.

`recv().await` returns `Result<Option<CapturePacket>>`; `check()` reports asynchronous
errors. `stop()` requests graceful NULL, then kills/reaps a blocked helper after a
1.6-second grace period (tested below two seconds). A private-registry observer
reports saved source/owner/core loss before killing the helper; there is no generic
healthy first-frame deadline. Drop also stops. The pipeline base clock becomes
available once the worker's initialization message arrives. Synthetic TestPattern
capture remains in-process.

PipeWire inputs must be `VideoSource::OwnedPipeWire`, resolved from the supervised
compositor on its owned policy-only graph. A bare numeric node ID cannot be a
source. Common, approximation, Legacy and raw bridges target the saved serial,
retain explicit connected FDs, and forbid fallback, movement, reconnect and linger.
The per-game audio graph is reused for video; no hardware monitors are enabled.

`CapturePacket { kind:CaptureKind::{Video,Audio}, pts_ns, payload }`:

- Video is one complete Annex-B H264/HEVC AU. Negotiate `container=annex_b`; do not
  feed this mode to an MPEG-TS demuxer. PTS is the raw capture clock transformed to
  the pipeline running-time domain. Encoders' artificial constant PTS offsets are
  inferred/validated against raw-input timestamps, never decoder arrival time.
- Audio is exactly960 stereo48kHz S16LE bytes (5ms) with the native audio-source PTS.
  Optional Opus encoding happens later, retaining this timestamp.

The packet queue is bounded to32 packets and8MiB; each payload is at most4MiB. Missing,
nonmonotonic or invalid PTS, raw/encoded mapping mismatch and capture/bus failure fail
explicitly. A full queue sheds packets instead: audio alone, video up to the next key
frame, which is asked for at once and every 500 ms. The raw-to-encoder timestamp ledger holds64 frames.

Fast paths use available native GStreamer NVENC H264/HEVC or software x264/H264.
When the selected native encoder factory is unavailable, the bounded FFmpeg bridge accepts NV12 for SDR or P010 for HDR.
Each raw frame keeps its source PTS in a FIFO; `-bf 0` and passthrough cadence prohibit
frame reorder/duplication. A local FRAMECRC-first tee announces each packet's exact
length/checksum before the matching elementary payload. No next-AUD/EOF lookahead
or arrival-time PTS is used. The bridge holds at most 2 queued raw frames (a frame that finds them full is skipped), 8 timestamp
entries,32MiB per raw frame and4MiB per encoded AU, with bounded diagnostics and
owned process-group shutdown. A single submitted raw frame yielded a complete,
independently decoded AU before any second input/EOF, on software H264 and real
Intel VAAPI H264/HEVC. Common-clock AV1 carries OBU temporal units. Direct X11 capture remains unsupported.

## Producer provenance and clock confidence

Stock Gamescope3.17 emits invalid SPA header timestamps. Strict `start()` queries
the actual PipeWire node and requires the private producer capability
`monotonic-snapshot-request-v1` or `monotonic-capture-complete-v1`; it disables
`do-timestamp` receive-clock fallback. The separately licensed pinned producer patch
and private build recipe are under dependencies/gamescope-pts. Neither capture
boundary is application presentation or physical screen time.

GstSystemClock was independently compared with CLOCK_MONOTONIC and matched within
microseconds; CLOCK_MONOTONIC_RAW differs on this host and must not be substituted.
The strict source uses a small original MIT C subclass over the installed
`pipewiresrc` GType. Its public GstBaseSrc `get_times` override disables pseudo-live
first-buffer rebasing. A Rust source-pad probe computes exactly producer MONOTONIC
minus the actual pipeline base time before rate conversion/encoding. Earlier-than-
base preroll is dropped; missing/invalid producer timestamps fail closed. In a209-
frame real producer test, source PTS + pipeline base equaled the actual producer
header timestamp on every frame, with0ns difference. The installed plugin remains
unchanged; diagnostic approximation uses its ordinary factory.

`start_with_options` permits explicit diagnostic experiments, including named
receive-clock approximation. Approximation is opt-in and is not strict Common mode.
A first zero-PTS buffer from an unverified source cannot authorize strict capture.

## Diagnostics (all off by default)

`MYGS_CAPTURE_MARKER_TRACE=/tmp/NEW.jsonl` records only pre-encoder video marker luma
(16x16 samples), raw PCM RMS, source PTS/base/actual callback clock, and per-kind
indices. The file is owner0600/create_new/O_NOFOLLOW. Streaming callbacks do no disk
I/O: a bounded512-item channel feeds a writer. Limits20k rows/8MiB; overflow/write
failure invalidates the diagnostic explicitly. A `trace_finished` footer carries
valid/error status. Never analyze an invalid trace or treat it as full content.

`MYGS_CAPTURE_BOUNDARY_LOG` records bounded source state changes/raw-source timing
for narrow developer investigations. `examples/clock_probe` compares three clocks.
`examples/markers` records only an owned synthetic source; `analyze_markers.py`
compares raw-probe and independently decoded edges. `examples/av_producer` supplies
a matched native-clock synthetic source with optional unique event schedule.

Examples require an explicit timestamped compositor via
`MYGS_TEST_GAMESCOPE_BINARY=/absolute/private/gamescope`. Any approximation experiment
requires `MYGS_PROBE_ALLOW_APPROXIMATE=true`; it is labeled and separate from strict
capture. Do not use periodic nearest-edge matching to hide integer-second skew;
the project timing harness now uses unique event IDs.

## Evidence and limits

Unit and opt-in integration tests cover encoder offset mapping, source provenance,
private software capture, queue overflow, stopped receiver, and stock-source refusal.
Actual patched source capture produced210 AUs and~1400 PCM packets over7 seconds.
GPU capture median~0.8ms and capture-to-publication median~0.66ms were measured on
this host. Raw/encoded marker PTS matched exactly, proving no encoder-added timestamp
phase. The later ready-frame export change resolves the measured extra vblank hold;
physical presentation/speaker timing remains a separate acceptance check.

No real Android display/speaker synchronization, AMD native backend, commercial
store launch handoff, microphone or full DualSense media support is certified here.

## Private producer ready-frame capture

The separately licensed private producer enables ready-frame capture by default.
`MYGS_CAPTURE_ON_READY=0` explicitly restores the older vblank capture schedule for
diagnostics/compatibility. Ready-frame capture exports a newly GPU-ready/latched game
commit directly rather than waiting the next display vblank. The capture deadline
grid defaults to the selected compositor refresh; a diagnostic `MYGS_CAPTURE_MAX_FPS`
override is available. Game/display refresh is unchanged. A vblank fallback handles
static subscribers/cursor/overlay damage, and subscription generations reset
capture deduplication. This is a scheduling change, never a PTS compensation.

On the VSync-driven SDL workload, game cadence stayed30.07fps while ready-to-
snapshot median fell32.24→0.064ms (p950.163ms). All five distinct source marker IDs
had audio-minus-video between−14.74 and−15.20ms in that run. The fixture sets its
audio flag before RenderPresent; it establishes the queue/workload boundary, not
physical display/speaker acceptance. The proposed120Hz workaround was rejected:
the same VSync workload rose30→120fps and capture work approximately quadrupled.
Static-first/resume, independently decoded EIS pointer movement without main-game
commits, and focused-window changes were checked in separate bounded synthetic runs.
The private producer default was promoted after the NVIDIA actual-network run
matched all5 unique source IDs within38.334ms (median−4.059ms) and the Android emulator
repeat retained the source bound. This default affects only the separately built
private artifact; the installed system compositor is unchanged.

The latest strict Intel VAAPI HEVC run (renderD129,8086:a780) emitted207 AUs and1400
PCM packets. Same-run five unique marker IDs retained0ms encoded-minus-raw PTS and
0ns producer-header mapping error. Actual game cadence30.091fps and capture29.998fps;
ready-to-snapshot median0.066ms/p950.228ms. Signed audio-minus-video was−12.26 to
−17.84ms for that SDL workload. This verifies the real Intel bridge/source boundary;
AMD hardware and physical/network acceptance are separate checks.

## Measured lifecycle cleanup

A rebuilt private PipeWire/NVENC Common+Opus active-disconnect fixture measured
GStreamer NULL transition16.632ms and entire attachment cleanup73.188ms. At the
configured5s disconnect deadline, the owned game received TERM at5.057s and its
independently tracked process exited5.065s. Private audio cleanup took24.020ms.
The remaining process-group wait was the explicit2s graceful escalation window;
separate status-CLI endpoint-idle waiting must not be labeled capture latency.
This case provides no evidence for a10s native/vendor stop stall. Developer
`MYGS_CLEANUP_TRACE=1` boundary records are disabled by default and bounded.

## Reproducing the final matrix

```
cc mss/capture/examples/sdl_vsync_probe.c \
  -o /tmp/mygs-sdl-vsync-probe $(pkg-config --cflags --libs sdl3) -lm
cargo build -p mss-capture --example markers
python3 mss/capture/examples/matrix.py /tmp/NEW-matrix \
  --compositor /absolute/private/gamescope
```

This sequential bounded harness covers actual NVIDIA H264/HEVC, Intel VAAPI
H264/HEVC and software H264; it expects the documented Intel renderD129 fixture on
this machine rather than silently pretending an absent device passed. It independently
decodes each AU, uniquely matches all five source events, checks exact producer/header
mapping and raw/encoded PTS, checks the unchanged38.334ms source-marker sampling
bound, records cleanup spans, tracks only its own descendants by PID+birth, and
checks the system default audio sink before/after every case. It never uses a
physical sink. Coordinate GPU source fixtures before measuring. Results remain
source/capture tests, not physical display/speaker or real-game performance claims.
