# mss-media

Independent MIT Rust integration of system Linux media tools. No Sunshine/Moonlight
implementation is copied. FFmpeg, GStreamer plugins, gamescope, PipeWire and
WirePlumber are external runtime programs and retain their licenses. In particular,
libx264 is not relicensed MIT by invoking it; distribution of those tools is separate
from this crate. This is a process-based initial backend, not a zero-copy emulator API.

## API

- `VideoConfig { width, height, fps, bitrate_kbps, encoder, container }` is serde data.
  `Encoder::{Auto,Nvenc,Vaapi{device},Software}` and `VideoContainer::{MpegTs,AnnexB}`.
- `VideoSource::{TestPattern,OwnedPipeWire{target}}` exists only in process. A bare
  PipeWire node ID or X11 window cannot be named. No desktop fallback is allowed.
- `spawn_video(&source,&config) -> Result<OwnedProcess>` starts encoding; take its
  async `tokio::process::ChildStdout` using `take_stdout()`. MPEG-TS byte chunks can
  be forwarded directly, in order, to the client decoder. Annex-B is also available
  for FFmpeg capture. A lost stream chunk may need keyframe recovery upstream.
- `build_video_plan(&source,&config,Option<frame_count>) -> Result<CommandPlan>`
  produces a program/argument plan and `.command()` for bounded offline verification.
  For PipeWire VAAPI use `spawn_video`, which owns a GStreamer raw-NV12 producer
  feeding FFmpeg; a single command plan cannot represent that two-process bridge.
- `probe() -> MediaCapabilities` reports installed encoder/plugin presence, not
  working hardware. `verify_encoder_for(encoder, codec).await` tests an explicit backend
  with a bounded encode. Automatic encoder choice for capture is `mss_capture::choose_video_encoder`
.
- `spawn_video_decoder_with_fullscreen(fullscreen)` returns an owned ffplay process with
  async `take_stdin()`.
- `audio_capture_plan(server, sink_name)?.spawn()` captures a named Pulse monitor.
  Prefer `PrivateAudioSink::spawn_capture()` for private sessions.
- Audio capture/playback API is raw stereo 48 kHz signed 16-bit little-endian PCM, 192000 B/s. The independent mss-audio crate provides optional negotiated Opus between capture and playback.
  `spawn_audio_decoder()` accepts it through stdin. The transport supplies sequence,
  scheduling, bounded buffering, and loss handling; no compressed audio is claimed.
- `OwnedProcess::{id,try_wait,take_stdout,take_stdin,request_shutdown,shutdown().await}`. Drop kills;
  shutdown explicitly waits for reaping. VAAPI producer auxiliaries are owned too.

## Private/mirrored launch

`spawn_gamescope(program,args,&config,Presentation::{Private,Mirrored},audio_sink).await`
returns `GamescopeSession { process, source }`. This is the launch, not an attachment
that should be used after launching a second copy of the game. Private uses gamescope
headless, mirrored uses its visible nested Wayland backend. Its own PipeWire node is
parsed from bounded startup diagnostics, then used as `source` for `spawn_video`.
The compositor process group (including the game) is killed on drop/explicit shutdown.

`PrivateAudioSink::create(name)` starts an owned private PipeWire graph and
policy-only WirePlumber, with no hardware monitoring and a dedicated null sink.
`name()`, `server()`, and `game_environment()` expose `PULSE_SINK`, `PULSE_SERVER`,
`SDL_AUDIODRIVER=pulseaudio`, and an absolute private `PIPEWIRE_REMOTE`. Apply **all four** to the game process; the optional
`audio_sink` argument on `spawn_gamescope` sets only sink selection and SDL audio.
For example, execute `/usr/bin/env` with these pairs and the actual game executable.
Do not set these environment variables globally.

`sink.spawn_capture()` records only its private monitor. Optional
`sink.enable_local_playback(explicit_system_sink)` creates a tunnel to the user's
system audio server and a loopback only inside the private graph. It does not set
or restore the system default. `close()` and Drop unload owned modules, reap the
private daemons and remove their private runtime directory.

This isolation is important when the user's only system sink is PipeWire Dummy
Output: adding an ordinary null sink to the system graph can temporarily replace
its default through policy even without calling set-default-sink.

## Verification on current hardware

`cargo test -p mss-media` runs portable plan/parser/process checks and a real software
encode/decode fixture. Hardware checks are opt-in:

```
cargo test -p mss-media -- --include-ignored
```

Verified on the available Linux Wayland / RTX 3090 machine:

- NVENC synthetic encoding.
- Headless gamescope launching synthetic ffplay test-pattern content, its owned
  PipeWire node -> GStreamer NVENC -> MPEG-TS -> independent FFmpeg RGB decode.
- Private-server 440-Hz audio tone capture produces nonzero PCM; system default
  remains unchanged and owned server/sink cleanup succeeds.
- Local playback tunnel/module setup without changing the system default.

Not certified: AMD encode on real hardware,
commercial-game launchers, portal node acquisition for already running games,
real emulator integration/zero-copy, physical speaker playback, client A/V sync,
codec recovery over packet loss, or all-driver compatibility. Explicit PipeWire
node IDs must come from an authorized source; arbitrary desktop selection is absent.

## Codec support

`VideoConfig.codec` is `VideoCodec::{H264,Hevc,Av1}` and defaults to H264 when absent
in old JSON. `VideoCodec::container()` supplies the appropriate container:
MPEG-TS for H264/HEVC; IVF for AV1. AV1 in MPEG-TS was experimentally decoded as
unknown binary data on the installed FFmpeg, so it is explicitly rejected instead
of silently delivering an unplayable stream. Set `container:"ivf"` for AV1.

FFmpeg backend mappings are H264/HEVC/AV1 NVENC, VAAPI, and software
libx264/libx265/libsvtav1. Installed encoders are not a hardware capability claim.
`probe().codecs` lists installation only. `verify_encoder_for(encoder,codec).await`
and `probe_encoder_codecs(&encoder).await` perform actual
bounded encode tests; the last returns per-codec `usable` and an error reason.
It is suitable for host-side capability negotiation, not a performance guarantee.

PipeWire directly uses GStreamer NVENC for H264/HEVC, or software x264 for H264.
VAAPI, AV1/IVF, and software HEVC use an owned raw-NV12 GStreamer-to-FFmpeg bridge.
No claim of zero-copy is made. CPU AV1 uses low-delay SVT-AV1 settings with bounded
thread parallelism; high-resolution real-time performance must still be measured.

Additional verified tests on RTX3090:

- H264 and HEVC actual NVENC encoding; AV1 NVENC rejected on this card.
- Independent CPU HEVC and AV1 encode/FFmpeg-decode frame-count fixtures.
- Brief silent visible gamescope test window, HEVC PipeWire/NVENC capture, MPEG-TS,
  independent RGB decode. This establishes mirrored video pipeline viability, not
  commercial-game/store compatibility or multi-player behavior.
- Private audio signal traverses the explicit local-output tunnel into the system
  Dummy Output monitor, with unchanged system default. No test tone was sent to
  physical speakers. Physical speaker behavior remains a manual check.


Guardian integration: when `MYGS_RESOURCE_ROOT` names an existing owner-only absolute
directory, audio and compositor socket paths live underneath it. Gamescope keeps
video capture on the original user's PipeWire graph and uses the exact owned EIS
socket exposed as `GamescopeSession.eis_socket`. Native game audio is independently
routed to the private graph through `PIPEWIRE_REMOTE`; direct ALSA hardware access
must still be restricted separately. Native pw-play isolation was verified.

Owned direct-game launch now verifies bubblewrap namespace availability and wraps
its game command with `/dev/snd` masked. GPU/input paths and approved audio server
sockets remain available. If isolation cannot start, private launch fails instead
of falling back to unrestricted local audio. Pulse and native PipeWire are routed
to the private graph. This is not a general untrusted-code sandbox and cannot make
an IPC request to an already running Steam/Epic process acquire the private graph.
Such source handoff remains uncertified until a dedicated adapter proves ownership.

Explicit `shutdown().await` now allows a two-second SIGTERM flush window before
SIGKILL of stragglers. A source-specific Save/Quit remains preferable where available.
The guardian is still required for cleanup after host SIGKILL, when Rust Drop cannot
run. Audio daemon diagnostics are continuously drained into a bounded 4096-byte tail;
oversized Unix socket paths fail with an actionable error before subprocess startup.

Additional hardware discovered and verified: Intel `8086:a780`, `/dev/dri/renderD129`.
Ignored conditional Intel tests first run a real codec probe; on this machine both
ran (not skipped): private H264 and mirrored HEVC, each 47 independently decoded
320x240 RGB frames via PipeWire -> raw NV12 -> Intel VAAPI -> MPEG-TS. AMD is absent.
This establishes these small fixtures only, not all cards or real-time throughput.

### Audio capture cadence measurement

The Pulse input now explicitly requests48kHz stereo and `fragment_size=960` bytes
(5ms S16LE). An isolated native-tone experiment measured default output arriving in
roughly50ms batches; input fragment960 reduced p95 chunk-read gaps to~5.5ms and
median first output from~95ms to~53ms. Output flush/direct/nobuffer experiments did
not show a separate clear benefit, so those flags were not added. No playback delay
or fixed A/V correction was introduced. The example `audio_latency` reproduces the
variant comparison.
This fixture does not measure source A/V sync, network latency or device playback.

`request_shutdown(&mut self) -> Result<()>` immediately sends SIGTERM to the owned
source process group (and owned auxiliaries), retaining ownership for later bounded
`shutdown().await` escalation/reaping. Hosts can signal a game at its lifecycle
deadline before waiting for media drains; requesting shutdown does not wait for
exit. Already-gone processes are accepted, while real signal errors are returned.

`MYGS_CLEANUP_TRACE=1` enables bounded metadata-only stderr records (event, process
ID, CLOCK_MONOTONIC nanoseconds) around process, private-audio and native capture
cleanup. It is a developer diagnostic, disabled by default; it records no game
arguments, profile paths, tokens or media content.
