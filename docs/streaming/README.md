# Streaming guide

How a game gets from the machine it runs on to the screen you play on, what it needs, and how to look inside. The
settings a player sees are in [features](../FEATURES.md); the code is in `host/`, `mss/` and `input/`.

## Priorities

1. **Input** reaches the host as fast as possible and is not lost.
2. **Audio** is continuous, in the right channels.
3. **Video** has low latency, balanced or smoothest pacing, at any size and rate the receiver supports.

## Pieces

| Program | Role |
| --- | --- |
| `myhost` | Pairing, session ownership, launch, input, sending media |
| `myguardian` | Owns the process group of one game and ends it with the session |
| `capture-station` | Captures and encodes for one session. A separate process, so a stuck plugin cannot block a close |
| `streamscope` | The MyGS build of gamescope. Every game runs inside it |
| `myclient` | Receives, decodes and plays on Linux, and sends input |
| `myinputv-guard` | Owns the output of a real DualSense on the client, and settles it if the client dies |

These come from the same build; do not mix them. Android has its own receiver in `apps/android/receiver` and
`apps/android/native`, on the same transport crate.

## What a host needs

- NVIDIA with NVENC, or AMD or Intel with VA-API. Frames stay on the graphics card. They go through system memory only
  when that card's path has certainly failed.
- GStreamer with its base, good, bad and libav plugins, PipeWire, and `pactl` for the game's own sound device.
- Access to controllers: the packages install the udev rule, and `packaging/udev/` has it for other systems.
- An open firewall: UDP 48189 for control and 48190 for media. The packages bring the firewalld service `mygs-desktop`.

## Capture

Streamscope is the only capture method. It tells MyGS when the game shows its first window and picture, and follows the
size the game draws. The Vulkan layer and the OpenGL library in `mss/vulkan-layer` only report that size.
A game that draws in HDR is captured in 10 bit where the host, the network and the screen can carry it.

## Transport

- **QUIC** carries pairing, the offer, control, input, keyframe requests and delivery reports, always encrypted and
  bound to the paired device.
- **UDP** carries video and game audio. The receiver proves itself with a token from the QUIC session. Media is
  encrypted when it leaves the home network. When no UDP packet arrives within 2 seconds, or UDP stops, media goes over QUIC.
- **Pacing:** the host spreads the packets of a frame over at most half a frame's time.
- **Loss:** adaptive error correction changes the share of repair data with the link. When a picture is lost, the
  receiver asks for a new one instead of waiting for the next regular one.
- **Waiting for late video:** 40 ms for Lowest latency, 80 ms for Balanced, 120 ms for Smoothest.
- **Bitrate** starts from what the route could carry last time and moves both ways with the receiver's reports.

## Codecs

Auto picks a codec both sides can carry at the requested size and rate, hardware before software: H.264 for SDR up to
2560×1440 at 120 fps, HEVC and then AV1 above that and for HDR. A manual choice offers only that codec.

`myclient --codec-self-test` decodes recorded samples with every decoder on the machine and prints one line for each. It
needs no host and no pairing. `cargo test -p mss-player --test codec_matrix` sends the same samples through loss and repair.

## Finding a host

A host is known by its certificate, never by its address. A device tries the last address, every address the host
reported, its Tailscale names, a search on the home network, and what other members last saw. Each answer has to prove the certificate.

## Client options

The desktop app sets these. For a run by hand:

| Option | Values |
| --- | --- |
| `--latency` | `low`, `balanced`, `quality` |
| `--width`, `--height`, `--fps` | The size and rate you want |
| `--codec` | `auto`, `h264`, `hevc`, `av1` |
| `--hdr` | `on`, `off` |
| `--bitrate` | 1000 to 360000 kbps; without it, automatic |
| `--stats-overlay` | `on`, `off` |
| `--windowed` | A window instead of the whole screen |

## Looking inside

| Variable | Side | Gives |
| --- | --- | --- |
| `MYGS_AUDIO_STATS=1` | Client | Audio cushion each second and video latency every 5 seconds |
| `MYGS_AUDIO_STATS_FILE=path` | Host | Capture and send gaps, and input handling time |
| `MYGS_GAME_LOG=path` | Host | What the game prints |
| `MYGS_VIDEO_DIAGNOSTICS=folder` | Both | Detailed events of the video path, read by `tools/video_diagnostics.py` |

The host writes one line every 10 seconds with the time each stage took: `MyGS stage times ...`, with the median and the 95th
percentile for capture, encoding and sending.

Measure capture, encoding, receiving, decoding, presentation and sound separately, and measure before you change
timing code. These times run on one machine's clock. None of them is the time from a button press to light on the screen.

## Known limits

- A receiver on Wi-Fi can hear short gaps when the system scans for networks. MyGS asks NetworkManager to wait during a stream.
- Waking a host depends on its network card, firmware and power state, and works from the same network.
- A host without the bundled Streamscope sends an older stream format, which the Linux client plays with ffplay.
